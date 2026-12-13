import { useEffect, useRef, useState } from "react";
import type { PageProps } from "../../entities/host/model";
import { linkSpeed, mainGpu, memory, type Hardware } from "../../entities/host/hardware";
import { deviceName, moonlightAddresses, shortAddress } from "../../entities/host/network";
import { presetCaption, presetMark, type PresetId } from "../../entities/host/tuning";
import { tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";
import { PresetCards } from "../../features/presets/PresetCards";
import { Readiness } from "../../features/readiness/Readiness";
import { PresetDetail } from "../quality/Quality";
import { Pairing } from "../home/Home";
import { EncoderTest } from "../quality/EncoderTest";
import "../quality/quality.css";
import "../home/home.css";
import "./welcome.css";

type Step = "meet" | "preset" | "connect";

/** The first run: meet the computer, pick how to stream, pair a device.
    Every step can be skipped; finishing or skipping marks the wizard done. */
export function Welcome({
  state,
  post,
  hardware,
  finish,
}: PageProps & { hardware: Hardware | null; finish: () => void }) {
  const steps: Step[] = state.tuning ? ["meet", "preset", "connect"] : ["meet", "connect"];
  const [step, setStep] = useState<Step>("meet");
  const index = steps.indexOf(step);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    heading.current?.focus({ preventScroll: true });
    scrollTo({ top: 0 });
  }, [step]);
  const next = () => setStep(steps[Math.min(index + 1, steps.length - 1)]);
  const titles: Record<Step, string> = {
    meet: "Знакомимся с компьютером",
    preset: "Как будем стримить",
    connect: "Подключите устройство",
  };
  return (
    <div className="welcome">
      <div className="welcome-bar">
        <ol className="steps" aria-label={tr("Шаги настройки")}>
          {steps.map((s, i) => (
            <li key={s} className={i < index ? "done" : i === index ? "current" : ""} aria-current={i === index ? "step" : undefined}>
              <span className="step-number">{i < index ? <Icon name="check" size={16} /> : i + 1}</span>
              <span className="step-name">{tr(titles[s])}</span>
            </li>
          ))}
        </ol>
        <button type="button" className="ghost" onClick={finish}>
          {tr("Пропустить настройку")}
        </button>
      </div>
      <h1 ref={heading} tabIndex={-1} className="welcome-title">
        {tr(titles[step])}
      </h1>
      {step === "meet" && <Meet state={state} post={post} hardware={hardware} next={next} />}
      {step === "preset" && <PresetStep state={state} post={post} next={next} />}
      {step === "connect" && <Connect state={state} post={post} hardware={hardware} finish={finish} />}
    </div>
  );
}

function Meet({ state, post, hardware, next }: PageProps & { hardware: Hardware | null; next: () => void }) {
  const report = hardware?.report;
  const gpu = report ? mainGpu(report) : null;
  const physical = report?.displays.filter((d) => !d.virtual_display) ?? [];
  const link = report?.network.find((a) => a.carries_bind) ?? report?.network.find((a) => a.default_route);
  const lines: [string, string | null][] = report
    ? [
        [
          "Видеокарта",
          gpu
            ? [gpu.name, gpu.encoder, gpu.codecs.filter((c) => !c.startsWith("HEVC ")).join(", ")]
                .filter(Boolean)
                .join(" · ")
            : tr("аппаратный кодировщик не найден"),
        ],
        [
          "Экран",
          physical[0]
            ? `${physical[0].width} × ${physical[0].height} · ${tr("до {value} Гц").replace("{value}", String(physical[0].max_hz || physical[0].hz))}${physical[0].hdr ? " · HDR" : ""}`
            : null,
        ],
        [
          "Сеть",
          link
            ? [link.kind === "wifi" ? "Wi‑Fi" : link.kind === "ethernet" ? "Ethernet" : link.name, linkSpeed(link.link_mbps)]
                .filter(Boolean)
                .join(" · ")
            : null,
        ],
        [
          "Процессор",
          report.system.cpu ? `${report.system.cpu} · ${memory(report.system.memory_mb)}` : null,
        ],
        [
          "Виртуальный экран",
          state.capabilities.os === "Windows"
            ? report.virtual_displays.installed
              ? tr("драйвер установлен")
              : tr("драйвер не установлен — трансляция покажет ваш монитор")
            : null,
        ],
      ]
    : [];
  return (
    <section className="welcome-step" aria-live="polite">
      <p className="intro">
        {tr("Rustyshine проверил видеокарту, экраны и сеть, чтобы подобрать настройки. Ничего не меняется, пока вы не нажмёте «Дальше».")}
      </p>
      {!report ? (
        <p className="welcome-wait">
          <span className="spinner" />
          {tr("Читаем видеокарту, экраны и сеть…")}
        </p>
      ) : (
        <dl className="meet">
          {lines
            .filter(([, value]) => value)
            .map(([label, value], i) => (
              <div key={label} className="meet-line" data-order={i}>
                <dt>{tr(label)}</dt>
                <dd>{value}</dd>
              </div>
            ))}
        </dl>
      )}
      {report && <EncoderTest state={state} post={post} hardware={hardware} />}
      <div className="scene-actions">
        <button
          type="button"
          className="primary large"
          disabled={state.hardware_test?.state === "running"}
          onClick={next}
        >
          {tr("Дальше")}
          <Icon name="forward" />
        </button>
      </div>
    </section>
  );
}

function PresetStep({ state, post, next }: PageProps & { next: () => void }) {
  const tuning = state.tuning!;
  // The recommendation comes preselected; the owner only confirms it.
  const [choice, setChoice] = useState<PresetId>(tuning.host.recommended);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const available = tuning.presets.filter((p) => p.available);
  return (
    <section className="welcome-step">
      <p className="intro">
        {tr("Разрешение и частоту кадров выберет устройство. Здесь — как компьютер будет кодировать и передавать картинку. Пресет можно сменить в любой момент на вкладке «Качество».")}
      </p>
      <PresetCards
        label={tr("Пресет")}
        selected={choice}
        onSelect={(id) => setChoice(id as PresetId)}
        cards={available.map((p) => ({
          id: p.id,
          name: tr(p.name),
          ...presetMark(p),
          caption: tr(presetCaption[p.id]),
          recommended: p.id === tuning.host.recommended,
          current:
            tuning.host.current?.id === p.id
              ? tuning.host.current.exact
                ? "exact"
                : "modified"
              : undefined,
          detail: (
            <PresetDetail
              preset={p}
              mode="simple"
              reasons={p.id === tuning.host.recommended ? tuning.host.reasons : null}
            />
          ),
        }))}
      />
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      <div className="scene-actions">
        <button
          type="button"
          className="primary large"
          disabled={busy}
          onClick={async () => {
            if (tuning.host.current?.id === choice && tuning.host.current.exact) return next();
            setBusy(true);
            const ok = await post(
              "/settings/preset",
              { id: choice, previous: tuning.host.fields },
              (message) => setError(message),
            );
            setBusy(false);
            if (ok) next();
          }}
        >
          {tr("Включить и продолжить")}
          <Icon name="forward" />
        </button>
      </div>
    </section>
  );
}

function Connect({
  state,
  post,
  hardware,
  finish,
}: PageProps & { hardware: Hardware | null; finish: () => void }) {
  const [paired] = useState(() => new Set(state.clients));
  const added = state.clients.filter((c) => !paired.has(c));
  const address = shortAddress(moonlightAddresses(state)[0], state.network.active.base);
  if (state.pending)
    return (
      <Pairing key={state.pending} id={state.pending} label={state.pending_label ?? state.pending} post={post} />
    );
  if (added.length)
    return (
      <section className="welcome-step">
        <p className="welcome-done">
          <Icon name="check" size={28} />
          {tr("«{name}» подключено. Выберите этот компьютер на устройстве, чтобы начать трансляцию.").replace(
            "{name}",
            deviceName(state, added[added.length - 1]),
          )}
        </p>
        <div className="scene-actions">
          <button type="button" className="primary large" onClick={finish}>
            {tr("Готово")}
          </button>
        </div>
      </section>
    );
  return (
    <section className="welcome-step">
      <p className="intro">
        {tr("Откройте Rustylight или Moonlight на ноутбуке, телефоне или телевизоре в той же сети. Когда устройство попросит PIN, здесь появятся четыре поля для него.")}
      </p>
      <p className="guide-address">{address}</p>
      <Readiness hardware={hardware} />
      <div className="guide">
        <section>
          <h2 className="part-title">Rustylight</h2>
          <ol>
            <li>{tr("Компьютер появится на главной сам; если нет — «Ввести адрес».")}</li>
            <li>{tr("Выберите его. Rustylight покажет четыре цифры.")}</li>
          </ol>
        </section>
        <section>
          <h2 className="part-title">Moonlight</h2>
          <ol>
            <li>{tr("Нажмите «+» и введите адрес выше.")}</li>
            <li>{tr("Выберите компьютер. Moonlight покажет PIN.")}</li>
          </ol>
        </section>
      </div>
      <p className="welcome-wait">
        <span className="spinner" />
        {tr("Ждём запрос от устройства…")}
      </p>
      <div className="scene-actions">
        <button type="button" className="large" onClick={finish}>
          {tr("Подключу позже")}
        </button>
      </div>
    </section>
  );
}
