import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { MAX_SAVE_NAME_LENGTH } from "../campaign/config/campaignConfig";
import { CampaignImportError, type CampaignSave } from "../campaign/core/types";
import { boosterEditions } from "../campaign/persistence/limitedPools";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";
import { downloadBlob } from "../services/fileDownload";

/** Campaign home: list, create, import, export and delete campaigns. */
export function CampaignListPage() {
  const { t, i18n } = useTranslation("campaign");
  const navigate = useNavigate();
  useAudioContext("menu");

  const saves = useCampaignStore((s) => s.saves);
  const status = useCampaignStore((s) => s.status);
  const [name, setName] = useState("");
  const [edition, setEdition] = useState("");
  const { pools } = useLimitedPools();
  const editions = useMemo(() => (pools ? boosterEditions(pools) : []), [pools]);
  const startEdition = edition || editions[0]?.code || "";
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  useEffect(() => {
    void useCampaignStore.getState().hydrate();
  }, []);

  const formatDate = (iso: string) =>
    new Intl.DateTimeFormat(i18n.language, { dateStyle: "medium" }).format(new Date(iso));

  async function handleCreate(event: FormEvent) {
    event.preventDefault();
    const created = await useCampaignStore.getState().create(name, startEdition);
    if (created) setName("");
  }

  async function handleImport(file: File | undefined) {
    if (!file) return;
    try {
      const imported = await useCampaignStore.getState().importText(await file.text());
      setNotice({ tone: "ok", text: t("notices.imported", { name: imported.name }) });
    } catch (cause) {
      const code = cause instanceof CampaignImportError ? cause.code : "unknown";
      setNotice({ tone: "error", text: t(`importErrors.${code}`) });
    } finally {
      if (fileInput.current) fileInput.current.value = "";
    }
  }

  async function handleExport(save: CampaignSave) {
    const file = useCampaignStore.getState().exportSave(save.id);
    if (!file) return;
    try {
      const result = await downloadBlob(
        file.filename,
        new Blob([file.contents], { type: "application/json" }),
        [{ description: "Campaign", accept: { "application/json": [".json"] } }],
      );
      if (result.kind === "failed") throw new Error("download failed");
      setNotice({ tone: "ok", text: t("notices.exported") });
    } catch {
      setNotice({ tone: "error", text: t("notices.exportFailed") });
    }
  }

  async function handleDelete(id: string) {
    await useCampaignStore.getState().remove(id);
    setPendingDelete(null);
  }

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate("/")} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell
          eyebrow={t("eyebrow")}
          title={t("title")}
          description={t("description")}
          layout="stacked"
          contentWidthClass="max-w-[760px]"
        >
          <div className="flex flex-col gap-5">
            <MenuPanel>
              <form onSubmit={handleCreate} className="flex flex-col gap-3 sm:flex-row sm:items-end">
                <label className="flex flex-1 flex-col gap-1.5 text-sm text-white/70">
                  {t("new.label")}
                  <input
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    maxLength={MAX_SAVE_NAME_LENGTH}
                    placeholder={t("new.placeholder")}
                    className="min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white placeholder:text-white/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30"
                  />
                </label>
                <label className="flex flex-col gap-1.5 text-sm text-white/70">
                  {t("new.edition")}
                  <select
                    value={startEdition}
                    onChange={(e) => setEdition(e.target.value)}
                    className="min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30"
                  >
                    {editions.map((e) => (
                      <option key={e.code} value={e.code}>
                        {e.name} ({e.code})
                      </option>
                    ))}
                  </select>
                </label>
                <button
                  type="submit"
                  disabled={name.trim().length === 0 || !startEdition}
                  className={menuButtonClass({ tone: "emerald", size: "sm", disabled: name.trim().length === 0 || !startEdition })}
                >
                  {t("new.create")}
                </button>
              </form>
            </MenuPanel>

            <MenuPanel>
              <div className="mb-3 flex items-center justify-between gap-3">
                <h2 className="text-base font-semibold text-white">{t("list.heading")}</h2>
                <button
                  type="button"
                  onClick={() => fileInput.current?.click()}
                  className={menuButtonClass({ tone: "slate", size: "xs" })}
                >
                  {t("actions.import")}
                </button>
                <input
                  ref={fileInput}
                  type="file"
                  accept="application/json,.json"
                  className="hidden"
                  data-testid="campaign-import-input"
                  onChange={(e) => void handleImport(e.target.files?.[0])}
                />
              </div>

              {notice && (
                <p
                  role="status"
                  className={`mb-3 rounded-[8px] border px-3 py-2 text-sm ${
                    notice.tone === "ok"
                      ? "border-emerald-300/20 bg-emerald-950/40 text-emerald-100"
                      : "border-red-300/20 bg-red-950/40 text-red-100"
                  }`}
                >
                  {notice.text}
                </p>
              )}

              {status === "loading" || status === "idle" ? (
                <p className="text-sm text-white/55">{t("list.loading")}</p>
              ) : status === "error" ? (
                <p className="text-sm text-red-200">{t("list.loadError")}</p>
              ) : saves.length === 0 ? (
                <p className="text-sm text-white/55">{t("list.empty")}</p>
              ) : (
                <ul className="flex flex-col gap-2">
                  {saves.map((save) => (
                    <li
                      key={save.id}
                      className="flex flex-col gap-2 rounded-[10px] border border-white/10 bg-slate-950/50 p-3 sm:flex-row sm:items-center sm:justify-between"
                    >
                      <div className="min-w-0">
                        <p className="truncate font-medium text-white">{save.name}</p>
                        <p className="text-xs text-white/50">
                          {t("list.gold", { gold: save.gold })} · {t("list.created", { date: formatDate(save.createdAt) })} ·{" "}
                          {t("list.updated", { date: formatDate(save.updatedAt) })}
                        </p>
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        {pendingDelete === save.id ? (
                          <>
                            <span className="text-xs text-white/70">{t("actions.confirmDelete")}</span>
                            <button
                              type="button"
                              onClick={() => void handleDelete(save.id)}
                              className={menuButtonClass({ tone: "red", size: "xs" })}
                            >
                              {t("actions.confirmDeleteYes")}
                            </button>
                            <button
                              type="button"
                              onClick={() => setPendingDelete(null)}
                              className={menuButtonClass({ tone: "neutral", size: "xs", ghost: true })}
                            >
                              {t("actions.confirmDeleteNo")}
                            </button>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              onClick={() => navigate(`/campaign/${save.id}`)}
                              className={menuButtonClass({ tone: "emerald", size: "xs" })}
                            >
                              {t("actions.open")}
                            </button>
                            <button
                              type="button"
                              onClick={() => void handleExport(save)}
                              className={menuButtonClass({ tone: "slate", size: "xs" })}
                            >
                              {t("actions.export")}
                            </button>
                            <button
                              type="button"
                              onClick={() => setPendingDelete(save.id)}
                              className={menuButtonClass({ tone: "red", size: "xs", ghost: true })}
                            >
                              {t("actions.delete")}
                            </button>
                          </>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </MenuPanel>
          </div>
        </MenuShell>
      </div>
    </div>
  );
}
