import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { buildCatalog } from "../campaign/core/collection";
import { dailyOffers, shopForDay, type DailyBuyRefusal } from "../campaign/core/dailyShop";
import { boosterPrice, type BoosterBundle, type BoosterPurchase, type BuyRefusal } from "../campaign/core/shop";
import { boosterEditions } from "../campaign/persistence/limitedPools";
import { localDay, useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const FIELD =
  "min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30";

/** Booster shop and the card shop of the day. */
export function CampaignShopPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools, failed } = useLimitedPools();
  const [edition, setEdition] = useState("");
  const [message, setMessage] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const editions = useMemo(() => (pools ? boosterEditions(pools) : []), [pools]);
  const selected = edition || editions[0]?.code || "";
  const catalog = useMemo(() => (pools ? buildCatalog(pools) : null), [pools]);
  const today = localDay(new Date());
  const offers = useMemo(() => (save && catalog ? dailyOffers(save.seed, today, catalog) : []), [save, catalog, today]);
  const purchased = save ? shopForDay(save.shop, today).purchased : [];

  type ShopReason = BuyRefusal | DailyBuyRefusal | "unknown-campaign";

  async function run(action: () => Promise<{ ok: true } | { ok: false; reason: ShopReason }>, okText: string) {
    setBusy(true);
    setMessage(null);
    try {
      const result = await action();
      setMessage(result.ok ? { tone: "ok", text: okText } : { tone: "error", text: t(`shop.refusal.${result.reason}`) });
    } catch (cause) {
      console.error("[campaign] shop action failed:", cause);
      setMessage({ tone: "error", text: t("shop.refusal.failed") });
    } finally {
      setBusy(false);
    }
  }

  const buy = (purchase: BoosterPurchase) =>
    run(() => useCampaignStore.getState().buyBoosters(id, purchase), t("shop.bought", { count: purchase.bundle }));

  const options: { purchase: BoosterPurchase; label: string }[] = [
    { purchase: { kind: "edition", setCode: selected, bundle: 1 }, label: t("shop.buyOne") },
    { purchase: { kind: "edition", setCode: selected, bundle: 10 }, label: t("shop.buyTen") },
    { purchase: { kind: "random", bundle: 1 as BoosterBundle }, label: t("shop.randomOne") },
    { purchase: { kind: "random", bundle: 10 as BoosterBundle }, label: t("shop.randomTen") },
  ];

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("shop.title")} layout="stacked" contentWidthClass="max-w-[760px]">
          {status === "ready" && !save ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
            </MenuPanel>
          ) : failed ? (
            <MenuPanel>
              <p className="text-sm text-red-200">{t("detail.boosters.loadError")}</p>
            </MenuPanel>
          ) : !save || !pools || !catalog ? (
            <MenuPanel>
              <p className="text-sm text-white/55">{t("detail.boosters.loading")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-4">
              <MenuPanel>
                <CampaignStatusBar save={save} />
                {message && (
                  <p role={message.tone === "error" ? "alert" : "status"} className={`mt-3 text-sm ${message.tone === "error" ? "text-red-200" : "text-emerald-300"}`}>
                    {message.text}
                  </p>
                )}
              </MenuPanel>

              <MenuPanel>
                <h2 className="mb-3 text-base font-semibold text-white">{t("shop.boosters")}</h2>
                <label className="mb-3 flex flex-col gap-1.5 text-sm text-white/70">
                  {t("detail.boosters.edition")}
                  <select value={selected} onChange={(e) => setEdition(e.target.value)} className={FIELD}>
                    {editions.map((e) => (
                      <option key={e.code} value={e.code}>
                        {e.name} ({e.code})
                      </option>
                    ))}
                  </select>
                </label>
                <div className="flex flex-wrap gap-2">
                  {options.map(({ purchase, label }) => {
                    const price = boosterPrice(purchase);
                    const off = busy || save.gold < price || (purchase.kind === "edition" && !selected);
                    return (
                      <button key={label} type="button" disabled={off} onClick={() => void buy(purchase)} className={menuButtonClass({ tone: "amber", size: "sm", disabled: off })}>
                        {label} · {t("status.gold", { gold: price })}
                      </button>
                    );
                  })}
                </div>
              </MenuPanel>

              <MenuPanel>
                <h2 className="mb-1 text-base font-semibold text-white">{t("shop.daily")}</h2>
                <p className="mb-3 text-xs text-white/55">{t("shop.dailyHint")}</p>
                <ul className="flex flex-col divide-y divide-white/6 text-sm">
                  {offers.map((offer) => {
                    const done = purchased.includes(offer.index);
                    const off = busy || done || save.gold < offer.price;
                    return (
                      <li key={offer.index} className={`flex items-center gap-2 py-1.5 ${done ? "opacity-50" : ""}`}>
                        <span className="min-w-0 flex-1 truncate text-white">
                          {offer.name} <span className="text-xs text-white/40">{offer.setCode}</span>
                          {offer.foil && <span className="ml-1 text-xs text-cyan-300">({t("detail.boosters.foil")})</span>}
                        </span>
                        <span className="shrink-0 text-xs text-white/60">{t(`rarity.${offer.tier}`)}</span>
                        <button
                          type="button"
                          disabled={off}
                          onClick={() => void run(() => useCampaignStore.getState().buyDailyCard(id, offer.index), t("shop.cardBought", { name: offer.name }))}
                          className={menuButtonClass({ tone: "amber", size: "xs", disabled: off })}
                        >
                          {done ? t("shop.sold") : t("status.gold", { gold: offer.price })}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </MenuPanel>
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}
