import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  DRAFT_BUILDER_LAYOUTS,
  DRAFT_PHONE_BUILDER_LAYOUTS,
  loadDraftWorkspacePreferences,
  saveDraftBuilderLayoutChoices,
  subscribeDraftBuilderLayoutChoices,
  type DraftBuilderLayoutChoices,
} from "../draft/workspace/workspacePreferences";

function savedChoices(): DraftBuilderLayoutChoices {
  const { builderLayout, phoneBuilderLayout } = loadDraftWorkspacePreferences();
  return { builderLayout, phoneBuilderLayout };
}

/**
 * The Limited deck builder's layouts: the wide one (desktop and tablet
 * landscape) and the phone one. Reads and writes the same saved preferences the
 * builder's own Layout controls use, and a mounted builder follows a change.
 */
export function DeckBuilderLayoutSection() {
  const { t } = useTranslation("settings");
  const [choices, setChoices] = useState(savedChoices);
  const [failed, setFailed] = useState(false);
  useEffect(() => subscribeDraftBuilderLayoutChoices((saved) => {
    setChoices(saved);
    setFailed(false);
  }), []);
  const save = (patch: Partial<DraftBuilderLayoutChoices>) => {
    setFailed(saveDraftBuilderLayoutChoices(patch) === null);
  };

  return (
    <>
      {failed && <p role="alert" className="text-sm text-amber-300">{t("deckBuilder.saveFailed")}</p>}
      <LayoutChoice
        legend={t("deckBuilder.wideLayout")}
        name="deck-builder-layout"
        options={DRAFT_BUILDER_LAYOUTS.map((layout) => ({
          value: layout,
          label: t(`deckBuilder.layouts.${layout}.label`),
          description: t(`deckBuilder.layouts.${layout}.description`),
        }))}
        value={choices.builderLayout}
        onChange={(builderLayout) => save({ builderLayout })}
      />
      <LayoutChoice
        legend={t("deckBuilder.phoneLayout")}
        name="deck-builder-phone-layout"
        options={DRAFT_PHONE_BUILDER_LAYOUTS.map((layout) => ({
          value: layout,
          label: t(`deckBuilder.phoneLayouts.${layout}.label`),
          description: t(`deckBuilder.phoneLayouts.${layout}.description`),
        }))}
        value={choices.phoneBuilderLayout}
        onChange={(phoneBuilderLayout) => save({ phoneBuilderLayout })}
      />
    </>
  );
}

/** A labelled set of radio cards, one line of description under each choice. */
function LayoutChoice<T extends string>({ legend, name, options, value, onChange }: {
  legend: string;
  name: string;
  options: ReadonlyArray<{ value: T; label: string; description: string }>;
  value: T;
  onChange(value: T): void;
}) {
  const id = useId();
  return (
    <fieldset className="min-w-0">
      <legend className="mb-2 block text-[0.68rem] font-semibold uppercase tracking-[0.18em] text-slate-500">
        {legend}
      </legend>
      <div className="grid gap-2 sm:grid-cols-2">
        {options.map((option) => {
          const checked = option.value === value;
          return (
            <label
              key={option.value}
              className={`flex min-h-11 cursor-pointer items-start gap-2 rounded-[14px] border px-3 py-2 transition-colors ${
                checked
                  ? "border-sky-400/60 bg-sky-500/14"
                  : "border-white/10 bg-black/18 hover:border-white/20"
              }`}
            >
              <input
                type="radio"
                name={name}
                value={option.value}
                checked={checked}
                onChange={() => onChange(option.value)}
                aria-labelledby={`${id}-${option.value}-label`}
                aria-describedby={`${id}-${option.value}-description`}
                className="mt-1 accent-cyan-500"
              />
              <span className="min-w-0 text-sm text-slate-200">
                <span id={`${id}-${option.value}-label`}>{option.label}</span>
                <span id={`${id}-${option.value}-description`} className="mt-0.5 block text-xs text-slate-400">
                  {option.description}
                </span>
              </span>
            </label>
          );
        })}
      </div>
    </fieldset>
  );
}
