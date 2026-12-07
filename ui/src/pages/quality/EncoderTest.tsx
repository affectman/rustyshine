import { useEffect, useRef } from "react";
import type { PageProps } from "../../entities/host/model";
import type { Hardware } from "../../entities/host/hardware";
import { diagnostic, language, tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";

const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1, minimumFractionDigits: 1 });
const date = new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "short" });

/** The offscreen encoder test: start, progress, and what it measured.
    Hidden on a host that does not offer it. */
export function EncoderTest({ state, post, hardware }: PageProps & { hardware: Hardware | null }) {
  const job = state.hardware_test;
  const result = hardware?.test;
  if (!job) return null;
  const running = job.state === "running";
  const rows = result && result.state !== "none" ? result.rows : [];
  return (
    <section className="block test" aria-labelledby="test-title">
      <div className="block-head">
        <h2 id="test-title" className="section-title">
          {tr("Проверка кодирования")}
        </h2>
        {result?.completed_at_ms && result.state !== "none" && !running && (
          <p className="hint">
            {tr("Проверено {date}").replace("{date}", date.format(new Date(result.completed_at_ms)))}
          </p>
        )}
      </div>
      {result?.state === "stale" && !running && (
        <p className="notice">
          <Icon name="refresh" size={18} />
          {tr("Результат устарел")}
          {result.stale_reason ? ": " + diagnostic(result.stale_reason) : "."}{" "}
          {tr("Проверьте ещё раз, чтобы пресеты учли новый драйвер.")}
        </p>
      )}
      {!rows.length && !running && (
        <p className="intro">
          {tr("Rustyshine закодирует синтетическую картинку в режимах 1080p60, 1440p120 и 4K60 и подберёт пресеты по замерам. Экраны и запущенные программы не затрагиваются. Это займёт до минуты.")}
        </p>
      )}
      {running ? (
        <Progress done={job.progress?.done ?? 0} total={job.progress?.total ?? 1} label={job.progress?.label ?? ""} />
      ) : (
        rows.length > 0 && (
          <table className="test-table">
            <caption className="visually-hidden">{tr("Время кодирования кадра, p95")}</caption>
            <thead>
              <tr>
                <th scope="col">{tr("Режим")}</th>
                <th scope="col">{tr("Кодирование кадра, p95")}</th>
                <th scope="col">
                  <span className="visually-hidden">{tr("Запас")}</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => {
                const share = row.p95_us / row.budget_us;
                // Half the frame leaves room for capture and sending; up to the
                // whole frame still keeps the rate, with less headroom.
                const verdict = share <= 0.5 ? "fits" : share <= 1 ? "tight" : "over";
                return (
                  <tr key={row.label} className={verdict}>
                    <th scope="row">
                      <span className="test-mode">{row.label}</span>
                      <span className="test-detail">{tr(row.detail)}</span>
                    </th>
                    <td className="test-value">
                      {number.format(row.p95_us / 1000)} <span className="dim">/ {number.format(row.budget_us / 1000)} {tr("мс")}</span>
                    </td>
                    <td className="test-bar">
                      <Bar value={share} />
                      <span className="test-verdict">
                        {tr(verdict === "fits" ? "с запасом" : verdict === "tight" ? "впритык" : "не успевает")}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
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
            {tr("Отменить")}
          </button>
        ) : (
          <button
            type="button"
            className={(rows.length ? "" : "primary ") + "large"}
            disabled={!job.available}
            onClick={() => void post("/hardware/test", {})}
          >
            <Icon name="gauge" />
            {rows.length ? tr("Проверить ещё раз") : tr("Проверить кодирование")}
          </button>
        )}
        {!job.available && job.unavailable_reason && !running && (
          <p className="hint">{diagnostic(job.unavailable_reason)}</p>
        )}
      </div>
    </section>
  );
}

function Progress({ done, total, label }: { done: number; total: number; label: string }) {
  return (
    <div className="test-progress" role="status">
      <div className="test-progress-head">
        <span className="spinner" />
        <span>{label ? diagnostic(label) : tr("Готовим кодировщик…")}</span>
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
