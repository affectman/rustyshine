import { useEffect, useRef, useState, type ReactNode } from "react";
import { tr } from "../../shared/i18n";
import "./presets.css";

export type PresetCard = {
  id: string;
  name: string;
  /** The big mark and the line under it, as the client's "1440" over "120 Гц". */
  mark: string;
  unit: string;
  caption: string;
  current?: "exact" | "modified";
  recommended?: boolean;
  unavailable?: boolean;
  detail: ReactNode;
};

/** Rustylight's preset strip: one focus stop, arrows move the choice, the
    chosen card opens to say what it changes. Choosing never applies by itself. */
export function PresetCards({
  label,
  cards,
  selected,
  onSelect,
}: {
  label: string;
  cards: PresetCard[];
  selected: string;
  onSelect: (id: string) => void;
}) {
  const strip = useRef<HTMLDivElement>(null);
  const [cut, setCut] = useState(false);
  useEffect(() => {
    const element = strip.current;
    if (!element) return;
    const update = () =>
      setCut(element.scrollWidth - element.scrollLeft - element.clientWidth > 4);
    // Bring the chosen card into view once, without scrolling the page. A sheet
    // opens its dialog after this effect, so wait for the first laid-out frame.
    const frame = requestAnimationFrame(() => {
      const chosen = element.querySelector<HTMLElement>(`[data-preset="${CSS.escape(selected)}"]`);
      if (chosen) {
        const card = chosen.parentElement!;
        const right = card.offsetLeft + card.offsetWidth - element.offsetLeft;
        if (right > element.clientWidth) element.scrollLeft = right - element.clientWidth + 24;
      }
      update();
    });
    element.addEventListener("scroll", update, { passive: true });
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => {
      cancelAnimationFrame(frame);
      element.removeEventListener("scroll", update);
      observer.disconnect();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const move = (step: number) => {
    const index = Math.max(
      0,
      cards.findIndex((c) => c.id === selected),
    );
    const next = cards[(index + step + cards.length) % cards.length];
    onSelect(next.id);
    requestAnimationFrame(() =>
      strip.current?.querySelector<HTMLElement>(`[data-preset="${next.id}"]`)?.focus(),
    );
  };
  return (
    <div
      ref={strip}
      className={"preset-strip" + (cut ? " cut" : "")}
      role="radiogroup"
      aria-label={label}
      onKeyDown={(event) => {
        if (!(event.target as HTMLElement).dataset.preset) return;
        if (event.key === "ArrowRight" || event.key === "ArrowDown") {
          event.preventDefault();
          move(1);
        } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
          event.preventDefault();
          move(-1);
        }
      }}
    >
      {cards.map((card) => {
        const open = card.id === selected;
        return (
          <div
            key={card.id}
            className={
              "preset" + (open ? " open" : "") + (card.unavailable ? " unavailable" : "") + (card.id === "custom" ? " custom" : "")
            }
          >
            <button
              type="button"
              role="radio"
              aria-checked={open}
              tabIndex={open ? 0 : -1}
              data-preset={card.id}
              className="preset-face"
              onClick={() => onSelect(card.id)}
            >
              <span className="preset-flags">
                {card.current && (
                  <span className="pill ok">
                    <span className="dot" />
                    {card.current === "exact" ? tr("presets.current") : tr("presets.current_modified")}
                  </span>
                )}
                {card.recommended && !card.current && <span className="pill">{tr("presets.recommended")}</span>}
              </span>
              <span className={"preset-mark" + (card.mark.length > 4 ? " long" : "")}>{card.mark}</span>
              <span className="preset-unit">{card.unit}</span>
              <span className="preset-name">{card.name}</span>
              <span className="preset-caption">{card.caption}</span>
            </button>
            {open && <div className="preset-detail">{card.detail}</div>}
          </div>
        );
      })}
    </div>
  );
}
