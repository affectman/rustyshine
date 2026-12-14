import { useEffect, useRef } from "react";
import type { PageProps } from "../../entities/host/model";
import type { Hardware, TestRow } from "../../entities/host/hardware";
import type { Mode } from "../../entities/mode/useMode";
import { diagnostic, language, tr, trHost, type MessageId } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";

const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1, minimumFractionDigits: 1 });
const date = new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "short" });

/** The host decides the verdict: "fits" leaves a fifth of the frame free. */
const verdicts: Record<TestRow["verdict"], MessageId> = {
  fits: "quality.with_headroom",
  tight: "quality.tight",
  over: "quality.too_slow",
  failed: "quality.failed",
};

/** The tables under "Все замеры", in this order. */
const groups: [TestRow["group"], MessageId][] = [
  ["presets", "quality.encoder_presets"],
  ["paths", "quality.frame_preparation"],
  ["options", "quality.quality_options"],
];

/** The offscreen encoder test: start, progress, and what it measured.
    Hidden on a host that does not offer it. */
export function EncoderTest({
  state,
  post,
  hardware,
  mode = "simple",
}: PageProps & { hardware: Hardware | null; mode?: Mode }) {
  const job = state.hardware_test;
  const result = hardware?.test;
  if (!job) return null;
  const running = job.state === "running";
  const rows = result && result.state !== "none" ? result.rows : [];
  const modes = rows.filter((row) => row.group === "modes");
  const more = groups
    .map(([group, title]) => [title, rows.filter((row) => row.group === group)] as const)
    .filter(([, list]) => list.length > 0);
  return (
    <section className="block test" aria-labelledby="test-title">
      <div className="block-head">
        <h2 id="test-title" className="section-title">
          {tr("quality.encoder_test")}
        </h2>
        {result?.completed_at_ms && result.state !== "none" && !running && (
          <p className="hint">
            {tr("quality.tested_date").replace("{date}", date.format(new Date(result.completed_at_ms)))}
            {result.steps > 0 && " · " + tr("quality.measurements_value").replace("{value}", String(result.steps))}
          </p>
        )}
      </div>
      {result?.state === "stale" && !running && (
        <p className="notice">
          <Icon name="refresh" size={18} />
          {tr("quality.result_is_out_of_date")}
          {result.stale_reason ? ": " + diagnostic(result.stale_reason) : "."}{" "}
          {tr("quality.test_again_so_presets_account_for")}
        </p>
      )}
      {!rows.length && !running && (
        <p className="intro">
          {tr("quality.rustyshine_encodes_synthetic_picture_at_1080p60")}
        </p>
      )}
      {running ? (
        <Progress done={job.progress?.done ?? 0} total={job.progress?.total ?? 1} label={job.progress?.label ?? ""} />
      ) : (
        rows.length > 0 && (
          <>
            {modes.length > 0 && <Results rows={modes} />}
            <p className="hint test-note">
              {tr("quality.with_headroom_means_encoding_takes_up")}
            </p>
            {more.length > 0 && (
              <details className="test-more" open={mode === "manual"}>
                <summary>{tr("quality.all_measurements")}</summary>
                {more.map(([title, list]) => (
                  <section key={title} className="test-group" aria-label={tr(title)}>
                    <h3>{tr(title)}</h3>
                    <Results rows={list} compact />
                  </section>
                ))}
              </details>
            )}
          </>
        )
      )}
      {job.error && !running && (
        <p className="form-error" role="alert">
          {diagnostic(job.error)}
        </p>
      )}
      <div className="scene-actions">
        {running ? (
          <button type="button" className="large" onClick={() => void post("/hardware/test/cancel", {})}>
            <Icon name="stop" />
            {tr("common.cancel")}
          </button>
        ) : (
          <button
            type="button"
            className={(rows.length ? "" : "primary ") + "large"}
            disabled={!job.available}
            onClick={() => void post("/hardware/test", {})}
          >
            <Icon name="gauge" />
            {rows.length ? tr("quality.test_again") : tr("quality.test_encoding")}
          </button>
        )}
        {!job.available && job.unavailable_reason && !running && (
          <p className="hint">{diagnostic(job.unavailable_reason)}</p>
        )}
      </div>
    </section>
  );
}

function Results({ rows, compact }: { rows: TestRow[]; compact?: boolean }) {
  const header = (text: MessageId) => (compact ? <span className="visually-hidden">{tr(text)}</span> : tr(text));
  return (
    <table className={"test-table" + (compact ? " compact" : "")}>
      <caption className="visually-hidden">{tr("quality.frame_encoding_time_p95")}</caption>
      <thead>
        <tr>
          <th scope="col">{header("quality.mode")}</th>
          <th scope="col">{header("quality.frame_encoding_p95")}</th>
          <th scope="col">
            <span className="visually-hidden">{tr("quality.headroom")}</span>
          </th>
        </tr>
      </thead>
      <tbody>
        {rows.map((row) => (
          <Result key={row.label + "|" + row.detail} row={row} />
        ))}
      </tbody>
    </table>
  );
}

function Result({ row }: { row: TestRow }) {
  const failed = row.verdict === "failed";
  return (
    <tr className={row.verdict}>
      <th scope="row">
        <span className="test-mode">{trHost(row.label)}</span>
        {row.detail && <span className="test-detail">{trHost(row.detail)}</span>}
      </th>
      <td className="test-value">
        {failed ? (
          "—"
        ) : (
          <>
            {number.format(row.p95_us / 1000)}{" "}
            <span className="dim">
              / {number.format(row.budget_us / 1000)} {tr("common.ms")}
            </span>
          </>
        )}
      </td>
      <td className="test-bar">
        {!failed && <Bar value={row.p95_us / row.budget_us} />}
        <span className="test-verdict">{tr(verdicts[row.verdict])}</span>
        {row.error && <span className="test-error">{diagnostic(row.error)}</span>}
      </td>
    </tr>
  );
}

function Progress({ done, total, label }: { done: number; total: number; label: string }) {
  return (
    <div className="test-progress" role="status">
      <div className="test-progress-head">
        <span className="spinner" />
        <span>{label ? diagnostic(label) : tr("quality.preparing_encoder")}</span>
        <span className="dim">
          {done} / {total}
        </span>
      </div>
      <Bar value={total ? done / total : 0} progress />
    </div>
  );
}

function Bar({ value, progress }: { value: number; progress?: boolean }) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    ref.current?.style.setProperty("--fill", String(Math.max(0.02, Math.min(1, value))));
  }, [value]);
  return (
    <span className={"bar" + (progress ? " progress" : "")} aria-hidden="true">
      <span ref={ref} className="bar-fill" />
    </span>
  );
}
