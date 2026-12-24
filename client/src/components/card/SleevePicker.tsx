import { useCallback, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { useCustomSleeveImages } from "../../hooks/useCustomSleeveImages";
import {
  DEFAULT_SLEEVE, PATTERNS, PRESET_COLORS, sleeveAsset, type ProfileSleeve,
} from "../../services/sleeves";

import { ColorPicker } from "../ui/ColorPicker";

type Tile = { id: string; name: string; url?: string; swatch?: string; choice: ProfileSleeve };

function SleeveOptions({
  label, tiles, selected, busy, choose,
}: {
  label: string;
  tiles: Tile[];
  selected: string;
  busy: boolean;
  choose: (choice: ProfileSleeve) => void;
}) {
  const active = Math.max(0, tiles.findIndex(({ id }) => id === selected));
  return (
    <div role="radiogroup" aria-label={label} className="flex flex-wrap gap-2">
      {tiles.map(({ id, name, url, swatch, choice }, index) => (
        <button
          key={id}
          type="button"
          role="radio"
          aria-checked={id === selected}
          aria-disabled={busy}
          aria-label={name}
          tabIndex={index === active ? 0 : -1}
          title={name}
          onClick={() => { if (!busy && id !== selected) choose(choice); }}
          onKeyDown={(event) => {
            const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
              : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
            if (!step || busy) return;
            event.preventDefault();
            const next = (index + step + tiles.length) % tiles.length;
            const radios = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]');
            radios?.[next]?.focus();
            if (tiles[next].id !== selected) choose(tiles[next].choice);
          }}
          className={`flex flex-col items-center gap-1 rounded px-0.5 text-xs outline-offset-2 focus-visible:outline-2 focus-visible:outline-white aria-disabled:cursor-wait ${swatch ? "w-8" : "w-16"}`}
        >
          <span
            style={swatch ? { backgroundColor: swatch } : undefined}
            className={`relative grid w-full place-items-center overflow-hidden rounded bg-slate-800 ring-2 ${swatch ? "aspect-square" : "aspect-[488/680]"} ${id === selected ? "ring-sky-400" : "ring-transparent"}`}
          >
            {url ? <img src={url} alt="" className="absolute inset-0 size-full object-cover object-center" />
              : !swatch && <span className="w-full break-words px-1 text-center">{name}</span>}
          </span>
          {url && <span className="w-full truncate">{name}</span>}
        </button>
      ))}
    </div>
  );
}

export function SleevePicker({
  value,
  onChange,
  onManageImages,
  deck = false,
}: {
  value: ProfileSleeve;
  onChange: (choice: ProfileSleeve) => void | Promise<void>;
  onManageImages?: () => void;
  deck?: boolean;
}) {
  const { t } = useTranslation("common");
  const pickerId = useId();
  const [showColorPicker, setShowColorPicker] = useState(false);
  const images = useCustomSleeveImages();
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<string>();
  const saving = useRef(false);
  const selection = value ?? DEFAULT_SLEEVE;
  const color = preview ?? selection.color;
  const title = t(deck ? "sleeves.deck" : "sleeves.profile");

  const save = useCallback(async (choice: ProfileSleeve) => {
    if (saving.current) return;
    saving.current = true;
    setPreview(undefined);
    setError(false);
    setBusy(true);
    try {
      await onChange(choice);
    } catch {
      setError(true);
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }, [onChange]);

  const patterns = [
    { id: "", name: t(deck ? "sleeves.inherit" : "sleeves.default"), choice: null },
    ...PATTERNS.map((pattern) => ({
      id: pattern, name: t(`sleeves.patterns.${pattern}`), url: sleeveAsset(pattern, color),
      choice: { ...selection, pattern },
    })),
  ];
  const colors = (Object.keys(PRESET_COLORS) as (keyof typeof PRESET_COLORS)[]).map((id) => ({
    id: PRESET_COLORS[id], name: t(`sleeves.colors.${id}`), swatch: PRESET_COLORS[id],
    choice: { ...selection, color: PRESET_COLORS[id] },
  }));
  const overlays = [
    { id: "", name: t("sleeves.noImage"), choice: value ? { pattern: value.pattern, color: value.color } : null },
    ...images.map((image, index) => ({
      id: image.hash, name: image.name ?? t("sleeves.custom", { number: index + 1 }),
      url: image.url, choice: { ...selection, custom: image.hash },
    })),
  ];

  return (
    <div className="space-y-2 text-sm text-slate-200">
      <p>{title}</p>
      <SleeveOptions label={title} tiles={patterns} selected={value?.pattern ?? ""} busy={busy} choose={save} />
      <p>{t("sleeves.color")}</p>
      <div className="flex flex-wrap items-center gap-2">
        <SleeveOptions label={t("sleeves.color")} tiles={colors} selected={value ? color : ""} busy={busy} choose={save} />
        <button
          type="button"
          aria-label={t("sleeves.customColor")}
          title={t("sleeves.customColor")}
          aria-expanded={showColorPicker}
          aria-controls={showColorPicker ? pickerId : undefined}
          className="grid size-8 place-items-center rounded border border-white/30 text-sm font-bold text-white outline-offset-2 focus-visible:outline-2"
          style={{ backgroundColor: color }}
          onClick={() => setShowColorPicker((open) => !open)}
        >
          <span aria-hidden="true" className="rounded bg-black/60 px-1">+</span>
        </button>
      </div>
      {showColorPicker && (
        <div id={pickerId}>
          <ColorPicker
            value={selection.color}
            onPreview={setPreview}
            onCommit={(next) => {
              if (!value || next !== value.color) void save({ ...selection, color: next });
            }}
            disabled={busy}
          />
        </div>
      )}
      <p>{t("sleeves.yourImage")}</p>
      <SleeveOptions label={t("sleeves.yourImage")} tiles={overlays} selected={value?.custom ?? ""} busy={busy} choose={save} />
      {onManageImages && (
        <button
          type="button"
          className="text-start text-xs text-sky-300 underline underline-offset-2 hover:text-sky-200 focus-visible:outline-2 focus-visible:outline-offset-2"
          onClick={onManageImages}
        >
          {t(images.length === 0 ? "sleeves.uploadImages" : "sleeves.manageImages")}
        </button>
      )}
      {busy && <p role="status">{t("sleeves.saving")}</p>}
      {error && <p role="alert" className="text-red-300">{t("sleeves.errors.storage")}</p>}
    </div>
  );
}
