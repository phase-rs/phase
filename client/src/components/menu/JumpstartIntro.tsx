import { motion, useReducedMotion } from "framer-motion";
import { Fragment, useEffect, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";

import type { JumpstartSeatThemes, JumpstartThemeCard } from "../../adapter/engine-queries.ts";
import { deriveImageUrl } from "../../services/scryfall.ts";
import { ManaSymbol } from "../mana/ManaSymbol.tsx";

const accents = ["#f58373", "#7dceff", "#f9cd69", "#7ae1b5"];
const colors: Record<JumpstartThemeCard["color"], [string, string]> = {
  White: ["W", "#f5e6b8"],
  Blue: ["U", "#6dc5f0"],
  Black: ["B", "#a89cac"],
  Red: ["R", "#f47d67"],
  Green: ["G", "#70b57d"],
  Colorless: ["C", "#c0bdc3"],
  Multicolor: ["", "#edba65"],
  Azorius: ["WU", "#a6d9ed"],
  Dimir: ["UB", "#8d9cc3"],
  Rakdos: ["BR", "#bf777d"],
  Gruul: ["RG", "#c6a061"],
  Selesnya: ["GW", "#bed294"],
  Orzhov: ["WB", "#c5b7ba"],
  Izzet: ["UR", "#ba9ac7"],
  Golgari: ["BG", "#8eaa82"],
  Boros: ["RW", "#edab8a"],
  Simic: ["GU", "#85baa9"],
};
const durationSeconds = 5;

export function JumpstartIntro({ seats, onFinish }: { seats: JumpstartSeatThemes[]; onFinish: () => void }) {
  const { t } = useTranslation("menu", { keyPrefix: "home.jumpstart.intro" });
  const reduceMotion = useReducedMotion();
  const [seconds, setSeconds] = useState(durationSeconds);
  useEffect(() => {
    if (seconds === 0) {
      onFinish();
      return;
    }
    const timer = window.setTimeout(() => setSeconds(seconds - 1), 1000);
    return () => window.clearTimeout(timer);
  }, [seconds, onFinish]);

  return (
    <main className="relative isolate flex min-h-dvh flex-col gap-8 overflow-hidden bg-[#120e1b] px-[3vw] py-5 text-[#fff2e5] sm:py-8">
      <div aria-hidden className="pointer-events-none absolute inset-0 -z-10 bg-[radial-gradient(ellipse_at_top_left,#472921_0%,transparent_48%),radial-gradient(ellipse_at_bottom_right,#3a1b2c_0%,transparent_42%)]" />
      <header>
        <h1 className="text-4xl font-black uppercase tracking-[.08em] sm:text-6xl">{t("title")}</h1>
        <p className="mt-2 text-sm text-stone-300 sm:text-lg">{t("description")}</p>
      </header>
      <div className="my-auto grid grid-cols-1 gap-4 md:grid-cols-2">
        {seats.map((seat, index) => {
          const accent = accents[index % accents.length];
          return (
            <motion.section
              key={index}
              initial={reduceMotion ? false : { x: index % 2 === 0 ? "-24vw" : "24vw", opacity: 0, scale: 0.96 }}
              animate={{ x: 0, opacity: 1, scale: 1 }}
              transition={{ duration: 0.56, delay: Math.floor(index / 2) * 0.18, ease: [0.16, 1, 0.3, 1] }}
              className="min-w-0 rounded-2xl border border-l-[5px] border-(--seat-accent)/55 bg-[#130d19]/90 p-3 shadow-xl sm:p-5"
              style={{ "--seat-accent": accent } as CSSProperties}
            >
              <h2 className="mb-3 text-lg leading-none font-black uppercase tracking-wider text-(--seat-accent) sm:text-3xl">
                {index === 0 ? t("you") : t("opponent", { number: index })}
              </h2>
              <div className="grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-2 sm:gap-3">
                {seat.themes.map((theme, themeIndex) => {
                  const [mana, color] = colors[theme.color];
                  const themeImage = theme.image;
                  return (
                    <Fragment key={themeIndex}>
                      {themeIndex > 0 && <span aria-hidden className="text-xl font-black text-stone-400 sm:text-3xl">+</span>}
                      <motion.div
                        initial={reduceMotion ? false : { opacity: 0, x: (index % 2 === 0 ? -1 : 1) * 24 }}
                        animate={{ opacity: 1, x: 0 }}
                        transition={{ duration: 0.4, delay: 0.18 + Math.floor(index / 2) * 0.18 + (index % 2 === 0 ? themeIndex : 1 - themeIndex) * 0.11 }}
                        className="relative isolate flex aspect-[2.8/1] min-h-20 flex-col items-start justify-between overflow-hidden rounded-xl border-t-4 bg-slate-950 p-2 sm:p-3"
                        style={{ borderColor: color }}
                      >
                        {themeImage && (
                          <img
                            src={deriveImageUrl(themeImage, "art_crop")}
                            alt=""
                            className="absolute inset-0 -z-20 size-full object-cover object-center"
                            onError={({ currentTarget }) => {
                              if (currentTarget.getAttribute("src") !== themeImage) currentTarget.src = themeImage;
                              else currentTarget.hidden = true;
                            }}
                          />
                        )}
                        <div aria-hidden className="absolute inset-0 -z-10 bg-linear-to-t from-black/95 to-black/10" />
                        <span className="max-w-full truncate rounded-full bg-[#120e1b]/90 px-2 py-0.5 text-[10px] font-bold text-stone-200 sm:text-xs" title={seat.edition.name}>{seat.edition.name}</span>
                        <div className="max-w-full">
                          <div className="mb-0.5 flex gap-0.5" aria-hidden>
                            {[...mana].map((shard) => <ManaSymbol key={shard} shard={shard} size="xs" />)}
                          </div>
                          <p className="truncate text-sm leading-tight font-extrabold text-white sm:text-2xl" title={theme.name}>{theme.name}</p>
                        </div>
                      </motion.div>
                    </Fragment>
                  );
                })}
              </div>
            </motion.section>
          );
        })}
      </div>
      <footer className="flex flex-wrap items-center justify-between gap-3 border-t border-white/10 pt-4 text-sm text-stone-300 sm:text-lg">
        <p>{seconds > 0 ? t("countdown", { seconds }) : t("starting")}</p>
        <button type="button" onClick={onFinish} className="rounded-lg border border-white/20 px-3 py-2 font-semibold text-stone-100 hover:bg-white/10 focus-visible:outline-2 focus-visible:outline-amber-200">{t("skip")}</button>
      </footer>
    </main>
  );
}
