import { useCallback, useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  isMissingApiKey,
  isProfileUsable,
  MAX_OUTPUT_TOKENS,
  normalizeMaxOutputTokens,
  useLlmStore,
} from "../../stores/llmStore";
import { useLlmProviderCatalog } from "../../hooks/useLlmProviderCatalog";
import {
  useLlmConnectionTest,
  type LlmTestState,
} from "../../hooks/useLlmConnectionTest";
import type {
  LlmProfile,
  LlmProviderCatalogEntry,
  LlmProviderId,
} from "../../services/llm/types";
import { MenuSelect } from "../ui/MenuSelect";

/**
 * Configure LLM opponents.
 *
 * LLM opponents are off unless a player builds a profile here and enables it —
 * and then binds it to a seat (in the AI opponent setup) or to draft bots (the
 * toggle below). With no profile, no LLM code path runs anywhere in the app.
 *
 * The provider list, default endpoints, and suggested models all come from the
 * engine (`phase_llm::catalog`), so this component renders a catalog rather
 * than carrying one. The free-text model field is the forward-compatibility
 * path: a model released after this build ships works by typing its id.
 */

// 44px is the minimum comfortable touch target; every interactive control in
// this panel meets it, since Settings is reachable on phones.
const TOUCH_TARGET = "min-h-[44px]";
const FIELD_CLASS =
  `${TOUCH_TARGET} w-full rounded-lg border border-white/10 bg-black/30 px-3 py-2 text-sm text-slate-100 placeholder:text-slate-500 focus:border-sky-400/60 focus:outline-none`;
const MENU_CLASS = `${TOUCH_TARGET} rounded-lg border border-white/10 bg-black/30 px-3 py-2 text-sm`;

/** Sentinel for "type a model id I don't have in the list". */
const CUSTOM_MODEL = "__custom__";


/** Menu value for "no default": unchosen seats stay on the built-in engine AI. */
const DEFAULT_OPPONENT_ENGINE = "engine";

export function LlmOpponentsSection() {
  const { t } = useTranslation("settings");
  const profiles = useLlmStore((s) => s.profiles);
  const addProfile = useLlmStore((s) => s.addProfile);
  const removeProfile = useLlmStore((s) => s.removeProfile);
  const updateProfile = useLlmStore((s) => s.updateProfile);
  const defaultOpponentProfileId = useLlmStore((s) => s.defaultOpponentProfileId);
  const setDefaultOpponentProfileId = useLlmStore((s) => s.setDefaultOpponentProfileId);
  const draftEnabled = useLlmStore((s) => s.draftEnabled);
  const setDraftEnabled = useLlmStore((s) => s.setDraftEnabled);
  const draftProfileId = useLlmStore((s) => s.draftProfileId);
  const setDraftProfileId = useLlmStore((s) => s.setDraftProfileId);
  const catalog = useLlmProviderCatalog();

  const usableProfiles = profiles.filter((profile) => isProfileUsable(profile, catalog));
  const defaultOpponent = profiles.find((profile) => profile.id === defaultOpponentProfileId);
  const opponentOptions = defaultOpponent && !usableProfiles.some((p) => p.id === defaultOpponent.id)
    ? [defaultOpponent, ...usableProfiles]
    : usableProfiles;

  return (
    <div className="flex flex-col gap-4">
      <p className="rounded-lg border border-sky-400/20 bg-sky-500/5 px-3 py-2.5 text-xs leading-relaxed text-slate-300">
        {t("llm.intro")}
      </p>

      {profiles.length === 0 && (
        <p className="text-xs text-slate-500">{t("llm.empty")}</p>
      )}

      <div className="flex flex-col gap-3">
        {profiles.map((profile) => (
          <ProfileCard
            key={profile.id}
            profile={profile}
            catalog={catalog}
            isDefaultOpponent={profile.id === defaultOpponentProfileId}
            onMakeDefaultOpponent={() => setDefaultOpponentProfileId(profile.id)}
            onChange={(patch) => updateProfile(profile.id, patch)}
            onRemove={() => removeProfile(profile.id)}
          />
        ))}
      </div>

      <button
        type="button"
        onClick={() => addProfile()}
        className={`${TOUCH_TARGET} self-start rounded-lg border border-sky-400/40 bg-sky-500/10 px-3 py-2 text-sm font-medium text-sky-100 transition-colors hover:bg-sky-500/20`}
      >
        {t("llm.addProvider")}
      </button>

      <div className="flex flex-col gap-2 rounded-lg border border-white/8 bg-black/20 px-3 py-2.5">
        <div className="flex min-w-0 flex-col">
          <span className="text-xs font-semibold text-slate-200">{t("llm.defaultOpponent.label")}</span>
          <span className="text-[10px] leading-relaxed text-slate-400">
            {t("llm.defaultOpponent.hint")}
          </span>
        </div>
        <MenuSelect
          ariaLabel={t("llm.defaultOpponent.label")}
          label={
            defaultOpponent
              ? profileLabel(defaultOpponent, t("llm.unnamed"))
              : t("llm.defaultOpponent.engine")
          }
          selectedValue={defaultOpponent?.id ?? DEFAULT_OPPONENT_ENGINE}
          items={[
            { value: DEFAULT_OPPONENT_ENGINE, label: t("llm.defaultOpponent.engine") },
            ...opponentOptions.map((profile) => ({
              value: profile.id,
              label: profileLabel(profile, t("llm.unnamed")),
            })),
          ]}
          onSelect={(value) =>
            setDefaultOpponentProfileId(value === DEFAULT_OPPONENT_ENGINE ? null : value)
          }
          menuLayout="dropdown"
          fitContainer
          className={MENU_CLASS}
        />
      </div>

      <div className="flex flex-col gap-2 rounded-lg border border-white/8 bg-black/20 px-3 py-2.5">
        <div className="flex items-center justify-between gap-3">
          <div className="flex min-w-0 flex-col">
            <span className="text-xs font-semibold text-slate-200">{t("llm.draftToggle.label")}</span>
            <span className="text-[10px] leading-relaxed text-slate-400">
              {t("llm.draftToggle.hint")}
            </span>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={draftEnabled}
            aria-label={t("llm.draftToggle.label")}
            disabled={usableProfiles.length === 0}
            onClick={() => setDraftEnabled(!draftEnabled)}
            className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors disabled:opacity-40 ${
              draftEnabled ? "bg-sky-500" : "bg-white/15"
            }`}
          >
            <span
              className={`inline-block h-5 w-5 transform rounded-full bg-white transition-transform ${
                draftEnabled ? "translate-x-5" : "translate-x-0.5"
              }`}
            />
          </button>
        </div>
        {draftEnabled && usableProfiles.length > 0 && (
          <MenuSelect
            ariaLabel={t("llm.draftToggle.profile")}
            label={
              usableProfiles.find((profile) => profile.id === draftProfileId)?.name
              || profileLabel(usableProfiles[0], t("llm.unnamed"))
            }
            selectedValue={draftProfileId ?? usableProfiles[0].id}
            items={usableProfiles.map((profile) => ({
              value: profile.id,
              label: profileLabel(profile, t("llm.unnamed")),
            }))}
            onSelect={setDraftProfileId}
            menuLayout="dropdown"
            fitContainer
            className={MENU_CLASS}
          />
        )}
      </div>
    </div>
  );
}

function profileLabel(profile: LlmProfile, fallback: string): string {
  return profile.name.trim() || profile.model.trim() || fallback;
}

/** Keep an invalid edit distinct from clearing the field to use the default. */
function parseOutputLimit(raw: string): number | null | undefined {
  if (raw === "") return null;
  if (/\D/.test(raw)) return undefined;
  return normalizeMaxOutputTokens(Number(raw)) ?? undefined;
}

function ProfileCard({
  profile,
  catalog,
  isDefaultOpponent,
  onMakeDefaultOpponent,
  onChange,
  onRemove,
}: {
  profile: LlmProfile;
  catalog: LlmProviderCatalogEntry[];
  isDefaultOpponent: boolean;
  onMakeDefaultOpponent: () => void;
  onChange: (patch: Partial<LlmProfile>) => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation("settings");
  const [test, setTest] = useState<LlmTestState>({ status: "idle" });
  // Local draft so the endpoint commits once, on blur, rather than per
  // keystroke. Re-synced whenever the stored value changes underneath (a
  // provider switch resets it to the new default).
  const [endpointDraft, setEndpointDraft] = useState(profile.baseUrl ?? "");
  useEffect(() => {
    setEndpointDraft(profile.baseUrl ?? "");
  }, [profile.baseUrl]);
  const commitEndpoint = useCallback(() => {
    const next = endpointDraft.trim() || null;
    if ((next ?? "") === (profile.baseUrl ?? "")) return;
    onChange({ baseUrl: next });
  }, [endpointDraft, profile.baseUrl, onChange]);
  const entry = catalog.find((row) => row.provider === profile.provider);
  const suggestedModels = entry?.models ?? [];
  // A model the player typed is "custom" precisely when the catalog does not
  // list it — including every model for a provider with no suggestions.
  const isCustomModel =
    !profile.model || !suggestedModels.some((model) => model.id === profile.model);
  const limitHintId = useId();
  const [limitDraft, setLimitDraft] = useState(String(profile.maxOutputTokens ?? ""));
  useEffect(() => {
    setLimitDraft(String(profile.maxOutputTokens ?? ""));
  }, [profile.maxOutputTokens, profile.provider]);
  const maxOutputTokens = entry?.defaultMaxOutputTokens == null
    ? profile.maxOutputTokens
    : parseOutputLimit(limitDraft);
  const commitLimit = () => {
    if (maxOutputTokens === undefined) return;
    setLimitDraft(String(maxOutputTokens ?? ""));
    if (maxOutputTokens !== profile.maxOutputTokens) onChange({ maxOutputTokens });
  };
  // A click can start the probe before blur commits the field to the store.
  const runTest = useLlmConnectionTest(
    maxOutputTokens === undefined ? null : { ...profile, maxOutputTokens },
    setTest,
  );
  const threadSwitchId = useId();
  const usesMessageThreads = profile.decisionContext === "messageThread";

  const onProviderChange = (value: string) => {
    const next = value as LlmProviderId;
    const nextEntry = catalog.find((row) => row.provider === next);
    // Switching vendor invalidates the model, the endpoint AND the credential
    // together. A model id is vendor-specific, and a key is issued by one
    // vendor -- carrying it over would send an OpenAI key to Anthropic at the
    // first decision. The store enforces this too; clearing it here keeps the
    // field visibly empty rather than showing a stale masked value. The
    // message-thread choice goes too: only one protocol honours it, so a new
    // vendor starts from the default.
    onChange({
      provider: next,
      model: nextEntry?.defaultModel ?? "",
      baseUrl: null,
      apiKey: "",
      decisionContext: "selfContained",
    });
  };

  return (
    <div className="flex flex-col gap-3 rounded-[14px] border border-white/10 bg-black/25 p-3">
      <div className="flex items-center gap-2">
        <input
          type="text"
          value={profile.name}
          placeholder={t("llm.namePlaceholder")}
          aria-label={t("llm.name")}
          onChange={(e) => onChange({ name: e.target.value })}
          className={FIELD_CLASS}
        />
        <button
          type="button"
          role="switch"
          aria-checked={profile.enabled}
          aria-label={t("llm.enable")}
          onClick={() => onChange({ enabled: !profile.enabled })}
          className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors ${
            profile.enabled ? "bg-emerald-500" : "bg-white/15"
          }`}
        >
          <span
            className={`inline-block h-5 w-5 transform rounded-full bg-white transition-transform ${
              profile.enabled ? "translate-x-5" : "translate-x-0.5"
            }`}
          />
        </button>
        <button
          type="button"
          onClick={onRemove}
          aria-label={t("llm.remove")}
          className={`${TOUCH_TARGET} shrink-0 rounded-lg border border-rose-400/30 px-2.5 text-sm text-rose-200 transition-colors hover:bg-rose-500/15`}
        >
          ✕
        </button>
      </div>

      <Field label={t("llm.provider")}>
        <MenuSelect
          ariaLabel={t("llm.provider")}
          label={entry?.displayName ?? profile.provider}
          selectedValue={profile.provider}
          items={catalog.map((row) => ({ value: row.value, label: row.displayName }))}
          onSelect={onProviderChange}
          menuLayout="dropdown"
          fitContainer
          className={MENU_CLASS}
        />
      </Field>

      <Field label={t("llm.model")}>
        {suggestedModels.length > 0 && (
          <MenuSelect
            ariaLabel={t("llm.model")}
            label={
              isCustomModel
                ? t("llm.customModel")
                : (suggestedModels.find((model) => model.id === profile.model)?.label
                  ?? profile.model)
            }
            selectedValue={isCustomModel ? CUSTOM_MODEL : profile.model}
            items={[
              ...suggestedModels.map((model) => ({ value: model.id, label: model.label })),
              { value: CUSTOM_MODEL, label: t("llm.customModel") },
            ]}
            onSelect={(value) => onChange({ model: value === CUSTOM_MODEL ? "" : value })}
            menuLayout="dropdown"
            fitContainer
            className={MENU_CLASS}
          />
        )}
        {(isCustomModel || suggestedModels.length === 0) && (
          <input
            type="text"
            value={profile.model}
            placeholder={t("llm.modelPlaceholder")}
            aria-label={t("llm.modelId")}
            onChange={(e) => onChange({ model: e.target.value })}
            className={`${FIELD_CLASS} mt-2`}
          />
        )}
      </Field>

      {entry?.defaultMaxOutputTokens != null && (
        <Field label={t("llm.maxOutputTokens.label")}>
          <input
            type="text"
            inputMode="numeric"
            aria-label={t("llm.maxOutputTokens.label")}
            aria-describedby={limitHintId}
            aria-invalid={maxOutputTokens === undefined}
            value={limitDraft}
            onChange={(e) => setLimitDraft(e.target.value)}
            onBlur={commitLimit}
            onKeyDown={(e) => {
              if (e.key === "Enter") commitLimit();
            }}
            className={FIELD_CLASS}
          />
          <div id={limitHintId} className="mt-1 space-y-1 text-xs leading-relaxed text-slate-400">
            {maxOutputTokens === undefined && (
              <p role="alert" className="text-amber-300">
                {t("llm.maxOutputTokens.invalid", { max: MAX_OUTPUT_TOKENS })}
              </p>
            )}
            <p>{t("llm.maxOutputTokens.defaultHint", { limit: entry.defaultMaxOutputTokens })}</p>
            <p>{t("llm.maxOutputTokens.hint")}</p>
          </div>
        </Field>
      )}

      <Field label={t("llm.endpoint")}>
        <input
          type="url"
          inputMode="url"
          value={endpointDraft}
          placeholder={
            entry?.defaultBaseUrl
            ?? (profile.provider === "Jev"
              ? t("llm.jevEndpointPlaceholder")
              : t("llm.endpointPlaceholder"))
          }
          aria-label={t("llm.endpoint")}
          // Committed on blur (or Enter), never per keystroke. Changing the
          // endpoint clears the credential — it is scoped to the server it was
          // issued for — and committing on every character would wipe the key on
          // the first one typed.
          onChange={(e) => setEndpointDraft(e.target.value)}
          onBlur={commitEndpoint}
          onKeyDown={(e) => {
            if (e.key === "Enter") commitEndpoint();
          }}
          className={FIELD_CLASS}
        />
        {profile.provider === "Jev" ? (
          <p className="mt-1 text-[10px] leading-relaxed text-slate-500">
            {t("llm.jevEndpointHint")}
          </p>
        ) : null}
      </Field>

      <Field label={t("llm.apiKey")}>
        <div className="flex flex-col gap-2">
          <input
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={profile.apiKey}
            placeholder={entry?.requiresApiKey ? t("llm.apiKeyPlaceholder") : t("llm.apiKeyOptional")}
            aria-label={t("llm.apiKey")}
            onChange={(e) => onChange({ apiKey: e.target.value })}
            className={FIELD_CLASS}
          />
          <label className={`${TOUCH_TARGET} flex cursor-pointer items-center gap-2 text-sm text-slate-300`}>
            <input
              type="checkbox"
              checked={profile.rememberApiKey}
              onChange={(e) => onChange({ rememberApiKey: e.target.checked })}
              className="h-4 w-4 rounded border-white/20 bg-black/30 text-sky-500 focus:ring-sky-400 focus:ring-2"
            />
            <span>{t("llm.rememberApiKey")}</span>
          </label>
          {profile.enabled && isMissingApiKey(profile, catalog) ? (
            <p role="status" className="mt-1 text-[11px] leading-relaxed text-amber-300">
              {t("llm.apiKeyMissing")}
            </p>
          ) : null}
          <p className="mt-1 text-[10px] leading-relaxed text-slate-500">
            {t("llm.apiKeyStorage")}
            {entry?.apiKeyUrl ? (
              <>
                {" "}
                <a
                  href={entry.apiKeyUrl}
                  target="_blank"
                  rel="noreferrer noopener"
                  className="text-sky-300 underline"
                >
                  {t("llm.apiKeyGet")}
                </a>
              </>
            ) : null}
          </p>
        </div>
      </Field>

      {/* Offered only where the engine's catalog says the protocol has message
          threads; the label is part of the click target, like the switch. */}
      {entry?.decisionContexts.includes("messageThread") ? (
        <div className="flex items-center justify-between gap-3 rounded-lg border border-white/8 bg-black/20 px-3 py-2.5">
          <label htmlFor={threadSwitchId} className="flex min-w-0 cursor-pointer flex-col">
            <span className="text-xs font-semibold text-slate-200">{t("llm.messageThreads.label")}</span>
            <span className="text-[10px] leading-relaxed text-slate-400">
              {t("llm.messageThreads.hint")}
            </span>
          </label>
          <button
            id={threadSwitchId}
            type="button"
            role="switch"
            aria-checked={usesMessageThreads}
            aria-label={t("llm.messageThreads.label")}
            onClick={() =>
              onChange({ decisionContext: usesMessageThreads ? "selfContained" : "messageThread" })
            }
            className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors ${
              usesMessageThreads ? "bg-sky-500" : "bg-white/15"
            }`}
          >
            <span
              className={`inline-block h-5 w-5 transform rounded-full bg-white transition-transform ${
                usesMessageThreads ? "translate-x-5" : "translate-x-0.5"
              }`}
            />
          </button>
        </div>
      ) : null}

      <div className="flex items-center gap-2">
        <button
          type="button"
          onClick={() => {
            commitLimit();
            runTest();
          }}
          disabled={test.status === "running" || !profile.model.trim() || maxOutputTokens === undefined}
          className={`${TOUCH_TARGET} rounded-lg border border-white/12 bg-white/5 px-3 text-xs font-medium text-slate-200 transition-colors hover:bg-white/10 disabled:opacity-40`}
        >
          {test.status === "running" ? t("llm.testing") : t("llm.test")}
        </button>
        {test.status === "ok" && (
          <span className="text-xs text-emerald-300">{t("llm.testOk")}</span>
        )}
        {test.status === "failed" && (
          <span className="min-w-0 break-words text-xs text-amber-300">
            {/* The reason is translated; the provider's own diagnostic is
                appended verbatim, because it is data and usually the useful
                half ("Incorrect API key provided"). */}
            {t(`llm.errors.${test.code}`)}
            {test.detail ? ` ${test.detail}` : ""}
          </span>
        )}
        {test.status === "idle" && (
          <span className="min-w-0 text-[10px] text-slate-500">{t("llm.testHint")}</span>
        )}
      </div>

      {isDefaultOpponent ? (
        <DefaultOpponentPrompt
          connected={test.status === "ok"}
          isDefault={true}
          onMakeDefault={onMakeDefaultOpponent}
        />
      ) : isProfileUsable(profile, catalog) ? (
        <DefaultOpponentPrompt
          connected={test.status === "ok"}
          isDefault={false}
          onMakeDefault={onMakeDefaultOpponent}
        />
      ) : null}
    </div>
  );
}

/**
 * The next step once a provider can be used: make it the opponent players get
 * without having to hunt for the seat picker.
 *
 * Shown only for a usable profile, so it never invites the player to default to
 * something the game would then ignore. Once chosen it collapses to a badge,
 * which keeps the card from nagging about a decision already made.
 */
function DefaultOpponentPrompt({
  connected,
  isDefault,
  onMakeDefault,
}: {
  connected: boolean;
  isDefault: boolean;
  onMakeDefault: () => void;
}) {
  const { t } = useTranslation("settings");

  if (isDefault) {
    return (
      <p
        role="status"
        className="self-start rounded-full border border-emerald-400/30 bg-emerald-500/10 px-3 py-1 text-[11px] font-medium text-emerald-200"
      >
        {t("llm.defaultPrompt.badge")}
      </p>
    );
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-sky-400/40 bg-sky-500/10 px-3 py-2.5">
      <p className="min-w-0 text-xs leading-relaxed text-sky-100">
        {connected ? t("llm.defaultPrompt.connected") : t("llm.defaultPrompt.ready")}
      </p>
      <button
        type="button"
        onClick={onMakeDefault}
        className={`${TOUCH_TARGET} shrink-0 rounded-lg border border-sky-300/50 bg-sky-500/25 px-3 text-xs font-semibold text-sky-50 transition-colors hover:bg-sky-500/40`}
      >
        {t("llm.defaultPrompt.action")}
      </button>
    </div>
  );
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div>
      <span className="mb-1.5 block text-[0.62rem] font-semibold uppercase tracking-[0.16em] text-slate-500">
        {label}
      </span>
      {children}
    </div>
  );
}
