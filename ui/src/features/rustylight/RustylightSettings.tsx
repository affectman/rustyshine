import { useEffect, useRef } from "react";
import { defaultExtensions, type PageProps } from "../../entities/host/model";
import { diagnostic, tr } from "../../shared/i18n";
import { Check, Field, Options } from "../../shared/ui/forms";

export const rustylightNames = [
  "Возможности Rustylight",
  "Адаптивный битрейт",
  "Общий буфер обмена",
  "Замер задержки",
  "Перенос сеанса между устройствами",
  "Выбор экрана из клиента",
  "Микрофон клиента",
] as const;

type Flag =
  | "adaptive_bitrate"
  | "clipboard"
  | "latency_probe"
  | "session_takeover"
  | "display_select"
  | "remote_restart";

const flags: { key: Flag; label: string; hint: string }[] = [
  {
    key: "adaptive_bitrate",
    label: "Адаптивный битрейт",
    hint: "При потерях или росте задержки хост снижает битрейт ниже лимита и плавно возвращает его. Поддерживается NVIDIA NVENC и AMD AMF.",
  },
  {
    key: "clipboard",
    label: "Общий буфер обмена",
    hint: "Текст, скопированный на хосте или клиенте, появляется на другой стороне. В буфере бывают пароли, поэтому по умолчанию выключено.",
  },
  {
    key: "latency_probe",
    label: "Замер задержки",
    hint: "Клиент измеряет время от нажатия до показа первого изменившегося кадра.",
  },
  {
    key: "session_takeover",
    label: "Перенос сеанса между устройствами",
    hint: "Другое сопряжённое устройство может продолжить идущую игру без её перезапуска.",
  },
  {
    key: "display_select",
    label: "Выбор экрана из клиента",
    hint: "Клиент переключает захват между активными мониторами хоста во время трансляции.",
  },
  {
    key: "remote_restart",
    label: "Перезагрузка ПК из клиента",
    hint: "Сопряжённое устройство может перезагрузить этот ПК, когда рабочий стол недоступен. Открытые программы закрываются без сохранения.",
  },
];

/** Features only Rustylight clients use; Moonlight never sees them. */
export function RustylightSettings({ state, post }: PageProps) {
  const current = state.settings.extensions ?? defaultExtensions;
  const c = state.capabilities;
  return (
    <section id="rustylight">
      <h3>{tr("Возможности Rustylight")}</h3>
      <p className="hint">
        {tr("Работают с клиентом Rustylight и действуют со следующего подключения.")}
      </p>
      {flags.map((flag) => (
        <div key={flag.key}>
          <Check
            label={flag.label}
            checked={current[flag.key]}
            onChange={(e) =>
              void post("/settings/extensions", { [flag.key]: e.target.checked })
            }
          />
          <small>{tr(flag.hint)}</small>
        </div>
      ))}
      <Field
        title="Микрофон клиента"
        hint="Голос клиента звучит на выбранном устройстве вывода. Чтобы программы видели его как микрофон, выберите вход виртуального кабеля."
      >
        <select
          id="microphoneOutput"
          value={current.microphone_output}
          onChange={(e) =>
            void post("/settings/extensions", {
              microphone_output: e.target.value,
            })
          }
        >
          <Options
            items={c.audio_outputs}
            selected={current.microphone_output}
            empty="Выключен"
          />
        </select>
      </Field>
      <VirtualMicrophoneSetup state={state} post={post} />
    </section>
  );
}

/**
 * The virtual cable that turns the client's voice into a microphone for programs on
 * this PC. The host installs VB-CABLE on request and names both of its sides.
 */
function VirtualMicrophoneSetup({ state, post }: PageProps) {
  const cable = state.capabilities.virtual_microphone;
  const setup = state.microphone_setup;
  const selected = (state.settings.extensions ?? defaultExtensions).microphone_output;
  // The `finished` count when this page started an install, or null.
  const started = useRef<number | null>(null);
  useEffect(() => {
    // After the install this page started, send the voice into the new cable. The
    // inventory may list the cable a few seconds after the install ends.
    if (started.current === null || !setup || setup.running) return;
    if (setup.finished === started.current) return;
    if (setup.error) {
      started.current = null;
    } else if (cable?.output) {
      started.current = null;
      if (!selected) void post("/settings/extensions", { microphone_output: cable.output });
    }
  });
  if (!cable) return null;
  const installing = setup?.running ?? false;
  const use = () => void post("/settings/extensions", { microphone_output: cable.output });
  const install = () => {
    started.current = setup?.finished ?? 0;
    void post("/virtual-microphone/install", {}).then((ok) => {
      if (!ok) started.current = null;
    });
  };
  return (
    <div className="field">
      {!cable.output ? (
        <>
          <p className="hint">
            {tr(
              "Чтобы программы на этом ПК, например Discord, слышали голос клиента как микрофон, нужен виртуальный кабель. Rustyshine скачает с vb-audio.com и установит VB-CABLE — драйвер VB-Audio. Он распространяется как donationware: если пригодится, поддержите автора на vb-cable.com.",
            )}
          </p>
          {state.admin?.remote ? (
            <p className="hint">
              {tr("Установить кабель можно из панели, открытой из трея Windows на этом ПК.")}
            </p>
          ) : (
            <div className="actions">
              <button type="button" disabled={installing} onClick={install}>
                {tr(
                  installing
                    ? "Установка… Подтвердите запрос Windows на этом ПК"
                    : "Установить виртуальный микрофон",
                )}
              </button>
            </div>
          )}
        </>
      ) : selected === cable.output ? (
        <p className="hint">
          {tr("В Discord и других программах выберите микрофон «{name}».").replace(
            "{name}",
            cable.input,
          )}
        </p>
      ) : (
        <div className="actions">
          <button type="button" onClick={use}>
            {tr("Использовать виртуальный микрофон")}
          </button>
        </div>
      )}
      {cable.default_output && (
        <p className="notice">
          {tr(
            "Windows выводит звук по умолчанию в виртуальный кабель: голос клиента смешается со звуком программ. Выберите другие колонки по умолчанию в параметрах звука Windows.",
          )}
        </p>
      )}
      {setup?.error && !installing && (
        <p className="form-error" role="alert">
          {diagnostic(setup.error)}
        </p>
      )}
    </div>
  );
}
