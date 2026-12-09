import { useEffect, useRef } from "react";
import type { PageProps } from "../../entities/host/model";
import type { Hardware, TestRow } from "../../entities/host/hardware";
import type { Mode } from "../../entities/mode/useMode";
import { diagnostic, language, tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";

const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1, minimumFractionDigits: 1 });
const date = new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "short" });

/** The host decides the verdict: "fits" leaves a fifth of the frame free. */
const verdicts: Record<TestRow["verdict"], string> = {
  fits: "с запасом",
  tight: "впритык",
  over: "не успевает",
  failed: "не удалось",
};

/** The tables under "Все замеры", in this order. */
const groups: [TestRow["group"], string][] = [
  ["presets", "Пресеты кодировщика"],
  ["paths", "Подготовка кадра"],
  ["options", "Настройки качества"],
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
          {tr("Проверка кодирования")}
        </h2>
        {result?.completed_at_ms && result.state !== "none" && !running && (
          <p className="hint">
            {tr("Проверено {date}").replace("{date}", date.format(new Date(result.completed_at_ms)))}
            {result.steps > 0 && " · " + tr("замеров: {value}").replace("{value}", String(result.steps))}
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
          <>
            {modes.length > 0 && <Results rows={modes} />}
            <p className="hint test-note">
              {tr("«С запасом» — кодирование занимает до 80 % времени кадра. Проверка идёт без игры: под нагрузкой видеокарта кодирует дольше.")}
            </p>
            {more.length > 0 && (
              <details className="test-more" open={mode === "manual"}>
                <summary>{tr("Все замеры")}</summary>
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

function Results({ rows, compact }: { rows: TestRow[]; compact?: boolean }) {
  const header = (text: string) => (compact ? <span className="visually-hidden">{tr(text)}</span> : tr(text));
  return (
    <table className={"test-table" + (compact ? " compact" : "")}>
      <caption className="visually-hidden">{tr("Время кодирования кадра, p95")}</caption>
      <thead>
        <tr>
          <th scope="col">{header("Режим")}</th>
          <th scope="col">{header("Кодирование кадра, p95")}</th>
          <th scope="col">
            <span className="visually-hidden">{tr("Запас")}</span>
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
        <span className="test-mode">{tr(row.label)}</span>
        {row.detail && <span className="test-detail">{tr(row.detail)}</span>}
      </th>
      <td className="test-value">
        {failed ? (
          "—"
        ) : (
          <>
            {number.format(row.p95_us / 1000)}{" "}
            <span className="dim">
              / {number.format(row.budget_us / 1000)} {tr("мс")}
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
