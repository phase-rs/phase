import { useState, type CSSProperties, type KeyboardEvent, type MouseEvent } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";

import { useOpenShellSettings } from "../components/chrome/ShellContext";
import type { ArcadeStyle } from "./uiStyle";

export interface HomeEntry {
  key: string;
  title: string;
  description: string;
  to: string;
  disabled: boolean;
}

/** Places on the Crimson style's world map, in percent of its picture. */
const MAP_PLACES = [[50.1, 23.7], [79.2, 36.7], [35.1, 57], [19.7, 31.5], [68.4, 67.4]] as const;

function ringPosition(offset: number, count: number): CSSProperties {
  const angle = (offset / count) * 2 * Math.PI;
  const depth = (Math.cos(angle) + 1) / 2;
  return {
    "--rx": Math.sin(angle).toFixed(3),
    "--ry": Math.cos(angle).toFixed(3),
    "--depth": depth.toFixed(3),
    zIndex: Math.round(depth * 10),
  } as CSSProperties;
}

/**
 * The home screen's destinations as a style's own menu: a slanted roster, a
 * song wheel, a ring of items or a map. One list of buttons serves all four;
 * pointing at or focusing one selects it, pressing it goes there.
 */
export default function ArcadeHomeMenu({ style, entries }: { style: ArcadeStyle; entries: HomeEntry[] }) {
  const { t } = useTranslation("menu");
  const navigate = useNavigate();
  const openSettings = useOpenShellSettings();
  const [selected, setSelected] = useState(0);
  const [from, setFrom] = useState(0);
  // The ring turns for the keyboard only. Turning it for a pointer would carry
  // the item out from under it, and the press would land on another.
  const [front, setFront] = useState(0);

  const items = [
    ...entries.map((entry) => ({ ...entry, go: (_: MouseEvent<HTMLButtonElement>) => void navigate(entry.to) })),
    ...(openSettings
      ? [{
          key: "settings",
          title: t("nav.settings"),
          description: "",
          disabled: false,
          go: (event: MouseEvent<HTMLButtonElement>) => openSettings("visual", event.currentTarget),
        }]
      : []),
  ];
  const current = items[selected] ?? items[0];

  const select = (index: number) => {
    if (index === selected) return;
    setFrom(selected);
    setSelected(index);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    const step = event.key === "ArrowDown" || event.key === "ArrowRight" ? 1
      : event.key === "ArrowUp" || event.key === "ArrowLeft" ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const buttons = [...event.currentTarget.querySelectorAll("button")];
    // A destination that is off cannot take focus; step over it.
    for (let next = selected + step, tried = 0; tried < items.length; next += step, tried++) {
      const button = buttons[(next + items.length * 2) % items.length];
      if (button.disabled) continue;
      button.focus();
      return;
    }
  };

  const place = (index: number) => MAP_PLACES[index % MAP_PLACES.length];
  const [fromX, fromY] = place(from);
  const [toX, toY] = place(selected);

  return (
    <section className={`home-menu home-menu--${style}`} aria-label={t("nav.label")}>
      <div className="home-menu__stage" aria-hidden="true">
        {style === "crimson" && (
          <svg viewBox="0 0 100 100" preserveAspectRatio="none">
            <line key={selected} x1={fromX} y1={fromY} x2={toX} y2={toY} vectorEffect="non-scaling-stroke" />
          </svg>
        )}
      </div>
      <ul className="home-menu__list" onKeyDown={onKeyDown}>
        {items.map((item, index) => (
          <li
            key={item.key}
            data-selected={index === selected}
            style={{
              "--i": index,
              "--d": Math.abs(index - selected),
              ...(style === "dungeon" ? ringPosition(index - front, items.length) : {}),
              ...(style === "crimson" ? { left: `${place(index)[0]}%`, top: `${place(index)[1]}%` } : {}),
            } as CSSProperties}
          >
            <button
              type="button"
              data-entry={item.key}
              disabled={item.disabled}
              onPointerEnter={(event) => { if (event.pointerType === "mouse") select(index); }}
              onFocus={(event) => {
                select(index);
                if (event.currentTarget.matches(":focus-visible")) setFront(index);
              }}
              onClick={item.go}
            >
              <i aria-hidden="true" />
              <span>{item.title}</span>
            </button>
          </li>
        ))}
      </ul>
      <div key={current.key} className="home-menu__detail" data-entry={current.key}>
        <h2>{current.title}</h2>
        {current.description && <p>{current.description}</p>}
      </div>
    </section>
  );
}
