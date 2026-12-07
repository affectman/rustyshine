/* Icons drawn on Rustylight's grid: 24 units, 2px round stroke
   (clients/launcher/ui/components.slint). The host-only ones follow the same hand. */
const paths = {
  play: "M8 5.5v13l10.5-6.5z",
  power: "M12 3v8 M6.3 6.6a8 8 0 1 0 11.4 0",
  link: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1 M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
  monitor: "M3 5h18v11H3z M8 20h8 M12 16v4",
  plus: "M12 5v14 M5 12h14",
  more: "M5 12h.01 M12 12h.01 M19 12h.01",
  refresh: "M20 11a8 8 0 1 0-2.3 5.7 M20 4v7h-7",
  back: "M15 5l-7 7 7 7",
  forward: "M9 5l7 7-7 7",
  gamepad:
    "M6 8h12a4 4 0 0 1 3.9 4.9l-1 4.3a2.5 2.5 0 0 1-4.4 1L14.6 16H9.4l-1.9 2.2a2.5 2.5 0 0 1-4.4-1l-1-4.3A4 4 0 0 1 6 8z M7 11v3 M5.5 12.5h3 M16 11.5h.01 M18 13.5h.01",
  check: "M5 12.5l4.5 4.5L19 7.5",
  close: "M6 6l12 12 M18 6L6 18",
  gpu: "M3 7h15v10H3z M18 10h3 M18 14h3 M7 17v3 M11 17v3 M14 17v3 M8 10h5v4H8z",
  wifi: "M2.5 9a14 14 0 0 1 19 0 M5.5 12.5a9.5 9.5 0 0 1 13 0 M8.8 16a5 5 0 0 1 6.4 0 M12 19.5h.01",
  ethernet: "M5 4h14v10H5z M9 14v3h6v-3 M12 17v3 M8 8h.01 M11 8h.01 M14 8h.01 M17 8h.01",
  shield: "M12 3l7 3v5c0 4.6-3 8.3-7 10-4-1.7-7-5.4-7-10V6z",
  gauge: "M4.5 17a8.5 8.5 0 1 1 15 0 M12 13l4-4 M12 13h.01",
  keyboard:
    "M3 7h18v10H3z M7 10h.01 M10 10h.01 M13 10h.01 M16 10h.01 M8 14h8",
  speaker: "M4 9.5h4L13 5v14l-5-4.5H4z M16.5 9a4 4 0 0 1 0 6 M19 6.5a7.5 7.5 0 0 1 0 11",
  cpu: "M7 7h10v10H7z M10 10h4v4h-4z M9.5 3v4 M14.5 3v4 M9.5 17v4 M14.5 17v4 M3 9.5h4 M3 14.5h4 M17 9.5h4 M17 14.5h4",
  search: "M10.5 17a6.5 6.5 0 1 1 0-13 6.5 6.5 0 0 1 0 13z M15.3 15.3L20 20",
  trash: "M4 7h16 M9 7V4h6v3 M6 7l1 13h10l1-13",
  sliders: "M4 7h10 M18 7h2 M14 5v4 M4 17h4 M12 17h8 M8 15v4",
  sparkle: "M12 3v4 M12 17v4 M3 12h4 M17 12h4 M6 6l2.5 2.5 M15.5 15.5L18 18 M18 6l-2.5 2.5 M8.5 15.5L6 18",
  stop: "M7 7h10v10H7z",
} as const;

export type IconName = keyof typeof paths;

export function Icon({
  name,
  size = 20,
  className,
}: {
  name: IconName;
  size?: number;
  className?: string;
}) {
  const filled = name === "play" || name === "stop";
  return (
    <svg
      className={className ? `icon ${className}` : "icon"}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      aria-hidden="true"
      focusable="false"
      fill={filled ? "currentColor" : "none"}
      stroke="currentColor"
      strokeWidth={filled ? 0 : 2}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={paths[name]} />
    </svg>
  );
}

/** Rustylight's mark: the amber chevron. */
export function Mark({ size = 30 }: { size?: number }) {
  return (
    <svg
      className="mark"
      width={size}
      height={size}
      viewBox="0 0 30 30"
      aria-hidden="true"
      focusable="false"
      fill="none"
      stroke="currentColor"
      strokeWidth={3}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M4 22L15 6l11 16" />
    </svg>
  );
}
