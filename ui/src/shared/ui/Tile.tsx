import type { ReactNode } from "react";
import { Icon, type IconName } from "./Icon";

/** The client's placeholder cover: FNV-1a of the title picks one of six
    two-tone gradients (rustylight/clients/launcher/src/launcher/wall.rs). */
export function coverIndex(title: string) {
  let hash = 2166136261;
  for (const byte of new TextEncoder().encode(title)) {
    hash = Math.imul(hash ^ byte, 16777619) >>> 0;
  }
  return hash % 6;
}

export function initial(title: string) {
  const letter = [...title.trim()].find((c) => /\p{L}|\p{N}/u.test(c));
  return (letter ?? "•").toLocaleUpperCase();
}

export function Tile({
  title,
  sub,
  badge,
  live,
  warn,
  onClick,
  label,
}: {
  title: string;
  sub?: ReactNode;
  badge?: ReactNode;
  live?: boolean;
  warn?: boolean;
  onClick: () => void;
  label?: string;
}) {
  return (
    <button
      type="button"
      className={"tile" + (live ? " live" : "") + (warn ? " warn" : "")}
      onClick={onClick}
      aria-label={label}
    >
      <span className={`tile-cover c${coverIndex(title)}`} aria-hidden="true">
        <span className="tile-initial">{initial(title)}</span>
      </span>
      {badge && <span className="tile-badge">{badge}</span>}
      <span className="tile-title">{title}</span>
      {sub && <span className="tile-sub">{sub}</span>}
    </button>
  );
}

export function ActionTile({
  icon,
  title,
  sub,
  onClick,
}: {
  icon: IconName;
  title: string;
  sub?: string;
  onClick: () => void;
}) {
  return (
    <button type="button" className="tile action-tile" onClick={onClick}>
      <Icon name={icon} size={30} />
      <span>
        <span className="tile-title">{title}</span>
        {sub && <span className="tile-sub">{sub}</span>}
      </span>
    </button>
  );
}
