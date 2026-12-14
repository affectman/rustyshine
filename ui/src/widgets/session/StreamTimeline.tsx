import { useEffect, useState, type PointerEvent } from "react";
import { tr, language, type MessageId } from "../../shared/i18n";
import { accessHeaders } from "../../entities/host/useHost";
import type { TimelinePoint } from "../../entities/host/model";
import { discarded, lossPercent, perSecond } from "./clientHealth";

const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });
/** How often a running stream's chart asks for new seconds. */
const REFRESH_MS = 2000;
/** The plot's own units; the SVG stretches them over the row. */
const WIDTH = 600;
const HEIGHT = 40;

/** The last ten minutes of the stream from `/timeline`: again every two seconds while it
    runs, once for the last stream. An older host without the route gives an empty chart. */
export function useTimeline(active: boolean) {
  const [points, setPoints] = useState<TimelinePoint[]>([]);
  useEffect(() => {
    const controller = new AbortController();
    const load = () =>
      fetch("/timeline", {
        headers: accessHeaders(),
        cache: "no-store",
        redirect: "error",
        signal: controller.signal,
      })
        .then((response) => (response.ok ? response.json() : null))
        .then((reply: { points?: TimelinePoint[] } | null) => setPoints(reply?.points ?? []))
        .catch(() => {});
    load();
    const timer = active ? setInterval(load, REFRESH_MS) : undefined;
    return () => {
      controller.abort();
      clearInterval(timer);
    };
  }, [active]);
  return points;
}

type Row = {
  label: MessageId;
  unit: MessageId | "%";
  value: (point: TimelinePoint) => number | null;
  /** Rows of one unit share a scale, so their lines compare. */
  scale: "fps" | "own";
};

const rows: Row[] = [
  { label: "session.sent_by_host", unit: "session.fps", value: (p) => p.send_fps, scale: "fps" },
  {
    label: "session.decoded_by_client",
    unit: "session.fps",
    value: (p) => (p.client ? perSecond(p.client.decoded, p.client) : null),
    scale: "fps",
  },
  {
    label: "session.discarded_by_client",
    unit: "session.fps",
    value: (p) => (p.client ? perSecond(discarded(p.client), p.client) : null),
    scale: "own",
  },
  {
    label: "session.packet_loss",
    unit: "%",
    value: (p) => (p.client ? lossPercent(p.client) : null),
    scale: "own",
  },
  { label: "session.rtt", unit: "session.ms", value: (p) => p.client?.rtt_ms ?? null, scale: "own" },
  {
    label: "session.client_decode_time_p95",
    unit: "session.ms",
    value: (p) => p.client?.decode_p95_ms ?? null,
    scale: "own",
  },
  { label: "session.video", unit: "session.mbps", value: (p) => p.video_mbps, scale: "own" },
];

/** A round top for a row's scale: 1, 2 or 5 times a power of ten. */
function niceMax(value: number) {
  if (!(value > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  return ([1, 2, 5, 10].find((step) => step * power >= value) ?? 10) * power;
}

/** "−4:05": how long before the newest second. */
function ago(seconds: number) {
  const whole = Math.max(0, Math.round(seconds));
  return `−${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

/** The line and its wash, broken where the row has no value. */
function paths(values: (number | null)[], x: (index: number) => number, max: number) {
  const y = (value: number) => HEIGHT - (Math.min(value, max) / max) * (HEIGHT - 2) - 1;
  const runs: [number, number][][] = [];
  let run: [number, number][] = [];
  values.forEach((value, index) => {
    if (value === null) {
      if (run.length) runs.push(run);
      run = [];
    } else run.push([x(index), y(value)]);
  });
  if (run.length) runs.push(run);
  const line = runs.map((r) => "M" + r.map(([px, py]) => `${px},${py}`).join("L")).join("");
  const area = runs
    .filter((r) => r.length > 1)
    .map((r) => `M${r[0][0]},${HEIGHT}L` + r.map(([px, py]) => `${px},${py}`).join("L") + `L${r[r.length - 1][0]},${HEIGHT}Z`)
    .join("");
  return { line, area };
}

export function StreamTimeline({
  points,
  fps,
  active,
}: {
  points: TimelinePoint[];
  fps: number;
  active: boolean;
}) {
  const [hover, setHover] = useState<number | null>(null);
  if (points.length < 2) return null;
  const first = points[0].t;
  const span = Math.max(points[points.length - 1].t - first, 1);
  const x = (index: number) => ((points[index].t - first) / span) * WIDTH;
  const shown = rows
    .map((row) => ({ row, values: points.map(row.value) }))
    .filter(({ values }) => values.some((value) => value !== null));
  const fpsTop = niceMax(
    Math.max(fps, ...shown.filter(({ row }) => row.scale === "fps").flatMap(({ values }) => values.map((v) => v ?? 0))),
  );
  const at = hover ?? points.length - 1;
  const pick = (event: PointerEvent<SVGSVGElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    const t = first + ((event.clientX - box.left) / box.width) * span;
    let nearest = 0;
    points.forEach((point, index) => {
      if (Math.abs(point.t - t) < Math.abs(points[nearest].t - t)) nearest = index;
    });
    setHover(nearest);
  };
  const unitText = (unit: Row["unit"]) => (unit === "%" ? unit : tr(unit));
  const format = (value: number | null, unit: Row["unit"]) =>
    value === null ? "—" : number.format(value) + unitText(unit);
  const table = points.slice(-60);
  return (
    <div className="timeline" onPointerLeave={() => setHover(null)}>
      {shown.map(({ row, values }) => {
        const max = row.scale === "fps" ? fpsTop : niceMax(Math.max(...values.map((v) => v ?? 0)));
        const { line, area } = paths(values, x, max);
        return (
          <div key={row.label} className="timeline-row">
            <span className="timeline-label">
              {tr(row.label)}
              <small>{"0–" + number.format(max) + unitText(row.unit)}</small>
            </span>
            <svg
              viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
              preserveAspectRatio="none"
              role="img"
              aria-label={`${tr(row.label)}: ${format(values[values.length - 1], row.unit)}`}
              onPointerMove={pick}
            >
              <line className="timeline-base" x1={0} x2={WIDTH} y1={HEIGHT - 0.5} y2={HEIGHT - 0.5} />
              <path className="timeline-area" d={area} />
              <path className="timeline-line" d={line} />
              {hover !== null && (
                <line className="timeline-cross" x1={x(at)} x2={x(at)} y1={0} y2={HEIGHT} />
              )}
            </svg>
            <span className="timeline-value">{format(values[at], row.unit)}</span>
          </div>
        );
      })}
      <div className="timeline-axis" aria-hidden="true">
        <span>{ago(span)}</span>
        <span>{hover === null ? "" : ago(points[points.length - 1].t - points[at].t)}</span>
        <span>{tr(active ? "session.now" : "session.end_of_stream")}</span>
      </div>
      <details className="timeline-table">
        <summary>{tr("session.last_minute_as_table")}</summary>
        <div className="timeline-scroll">
          <table>
            <thead>
              <tr>
                <th>{tr("session.second")}</th>
                {shown.map(({ row }) => (
                  <th key={row.label}>{tr(row.label)}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {table.map((point) => (
                <tr key={point.t}>
                  <td>{ago(points[points.length - 1].t - point.t)}</td>
                  {shown.map(({ row }) => (
                    <td key={row.label}>{format(row.value(point), row.unit)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </div>
  );
}
