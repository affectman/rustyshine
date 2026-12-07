import { useState } from "react";
import { tr } from "../../shared/i18n";
import { Check, Field, SaveForm } from "../../shared/ui/forms";
import {
  inputKeys,
  inputLabels,
  type AmfQuality,
  type NvencInput,
  type NvencNv12,
  type NvencOptions,
  type PageProps,
  type Stream,
} from "../../entities/host/model";
import {
  amfQualities,
  amfAv1Label,
  amfQualityLabel,
  amfVbaqLabel,
  defaultNvenc,
  nv12Paths,
  nvencInputLabel,
  nvencNv12Label,
  nvencPasses,
} from "../../entities/host/encoding";
const timing = "Применяется при следующем подключении.";
export const settingNames = {
  input: ["Удалённый ввод", "Клавиатура", "Мышь", "Геймпад"],
  quality: [
    "Качество соединения",
    "Лимит видеобитрейта, Мбит/с",
    "Избыточность видео (FEC), %",
  ],
  nvenc: [
    "NVIDIA NVENC",
    "Пресет производительности",
    "Проходы кодирования",
    "Spatial AQ",
    "Запас буфера VBV, %",
  ],
  amf: ["AMD AMF", amfQualityLabel, amfVbaqLabel, amfAv1Label],
  windows: ["Кодировщик", "GPU"],
  linux: ["Кодировщик", "H.264"],
};
type NumberField = "bitrate_limit_mbps" | "fec_percent" | "vbv_increase";
type Fields = Omit<Stream, "nvenc" | NumberField> &
  Omit<NvencOptions, NumberField> &
  Record<NumberField, string> & {
    nvenc_input: NvencInput;
    nvenc_nv12: NvencNv12;
    amf_quality: AmfQuality | null;
    amf_vbaq: boolean | null;
    amf_av1: boolean;
  };
type Changes = { previous: Partial<Fields>; values: Partial<Fields> };
const empty = (): Changes => ({ previous: {}, values: {} });
const defaults: Fields = {
  ...defaultNvenc,
  keyboard: true,
  mouse: true,
  gamepad: true,
  bitrate_limit_mbps: "0",
  fec_percent: "20",
  vbv_increase: "0",
  linux_encoder: "auto",
  windows_encoder: "auto",
  nvenc_input: "nv12",
  nvenc_nv12: "video-processor",
  amf_quality: null,
  amf_vbaq: null,
  amf_av1: false,
};
export type Group = keyof typeof settingNames;
const groupFields: Record<Group, (keyof Fields)[]> = {
  input: [...inputKeys],
  quality: ["bitrate_limit_mbps", "fec_percent"],
  nvenc: ["preset", "passes", "spatial_aq", "vbv_increase", "nvenc_input", "nvenc_nv12"],
  amf: ["amf_quality", "amf_vbaq", "amf_av1"],
  linux: ["linux_encoder"],
  windows: ["windows_encoder"],
};

function streamPatch(values: Partial<Fields>) {
  const patch: Record<string, unknown> = {};
  const nvenc: Record<string, unknown> = {};
  const amf: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(values)) {
    switch (key) {
      case "vbv_increase":
        nvenc[key] = Number(value);
        break;
      case "preset":
      case "passes":
      case "spatial_aq":
        nvenc[key] = value;
        break;
      case "amf_quality":
        amf.quality = value;
        break;
      case "amf_vbaq":
        amf.vbaq = value;
        break;
      case "bitrate_limit_mbps":
      case "fec_percent":
        patch[key] = Number(value);
        break;
      default:
        patch[key] = value;
    }
  }
  if (Object.keys(nvenc).length) patch.nvenc = nvenc;
  if (Object.keys(amf).length) patch.amf = amf;
  return patch;
}

export function StreamSettings({
  group,
  state,
  post,
}: { group: Group } & PageProps) {
  const { nvenc, ...stream } = state.settings.stream;
  const saved: Fields = {
    ...defaults,
    ...stream,
    ...nvenc,
    bitrate_limit_mbps: String(stream.bitrate_limit_mbps ?? defaults.bitrate_limit_mbps),
    fec_percent: String(stream.fec_percent ?? defaults.fec_percent),
    vbv_increase: String(nvenc?.vbv_increase ?? defaults.vbv_increase),
    nvenc_input: state.settings.nvenc_input ?? defaults.nvenc_input,
    nvenc_nv12: state.settings.nvenc_nv12 ?? defaults.nvenc_nv12,
    amf_quality: state.settings.amf?.quality ?? null,
    amf_vbaq: state.settings.amf?.vbaq ?? null,
    amf_av1: state.settings.amf_av1 ?? false,
  };
  const [changes, setChanges] = useState(empty);
  const [reloadVersion, setReloadVersion] = useState(0);
  const draft = { ...saved, ...changes.values };
  const change = <K extends keyof Fields>(key: K, value: Fields[K]) =>
    setChanges((current) => ({
      previous: Object.hasOwn(current.previous, key)
        ? current.previous
        : { ...current.previous, [key]: saved[key] },
      values: { ...current.values, [key]: value },
    }));
  const stale = groupFields[group].some((key) =>
    Object.hasOwn(changes.previous, key) &&
    changes.previous[key] !== saved[key] &&
    changes.values[key] !== saved[key]);
  const reset = () =>
    setChanges((current) => {
      const previous = { ...current.previous };
      const values = { ...current.values };
      const resetField = <K extends keyof Fields>(key: K) => {
        if (!Object.hasOwn(previous, key)) previous[key] = saved[key];
        values[key] = defaults[key];
      };
      for (const key of groupFields[group]) {
        if (key !== "nvenc_input" || state.capabilities.nvenc_bgra) resetField(key);
      }
      return { previous, values };
    });
  return (
    <section>
      <h3>{tr(settingNames[group][0])}</h3>
      <p className="hint">{tr(timing)}</p>
      <SaveForm
        key={reloadVersion}
        reset={reset}
        reload={stale ? () => {
          setChanges(empty());
          setReloadVersion((version) => version + 1);
        } : undefined}
        submit={async (_data, reject) => {
          if (!Object.keys(changes.values).length) return true;
          const ok = await post("/settings/stream", {
            ...streamPatch(changes.values),
            previous: streamPatch(changes.previous),
          }, reject);
          if (ok) setChanges(empty());
          return ok;
        }}
      >
        {group === "input" &&
          inputKeys
            .filter((k) => k !== "gamepad" || state.capabilities.gamepad)
            .map((k) => (
              <Check
                key={k}
                label={inputLabels[k]}
                checked={draft[k]}
                onChange={(e) => change(k, e.target.checked)}
              />
            ))}
        {group === "quality" && (
          <>
            <Field
              title={settingNames.quality[1]}
              hint="0 использует битрейт Moonlight. Лимит помогает оставить полосу для других устройств."
            >
              <input
                type="number"
                name="limit"
                min={0}
                max={250}
                required
                value={draft.bitrate_limit_mbps}
                onChange={(e) => change("bitrate_limit_mbps", e.target.value)}
              />
            </Field>
            <Field
              title={settingNames.quality[2]}
              hint="Дополнительные пакеты помогают восстановить потерянные данные и занимают полосу сети. По умолчанию 20%."
            >
              <input
                type="number"
                name="fec"
                min={0}
                max={100}
                required
                value={draft.fec_percent}
                onChange={(e) => change("fec_percent", e.target.value)}
              />
            </Field>
          </>
        )}
        {group === "windows" && (
          <Field
            title="GPU"
            hint="Авто использует адаптер выбранного монитора. Для другого GPU выберите подключённый к нему экран."
          >
            <select
              value={draft.windows_encoder}
              onChange={(e) => change("windows_encoder", e.target.value)}
            >
              <option value="auto">{tr("Авто")}</option>
              {[
                ...new Set([
                  ...state.capabilities.encoders,
                  ...(draft.windows_encoder !== "auto"
                    ? [draft.windows_encoder]
                    : []),
                ]),
              ].map((id) => (
                <option key={id}>{id}</option>
              ))}
            </select>
          </Field>
        )}
        {group === "linux" && (
          <Field title="H.264">
            <select
              value={draft.linux_encoder}
              onChange={(e) => change("linux_encoder", e.target.value)}
            >
              <option value="auto">{tr("Авто")}</option>
              {[
                ...new Set([
                  ...state.capabilities.encoders,
                  ...(draft.linux_encoder !== "auto"
                    ? [draft.linux_encoder]
                    : []),
                ]),
              ].map((id) => (
                <option key={id}>{id}</option>
              ))}
            </select>
          </Field>
        )}
        {group === "amf" && (
          <>
            <Field
              title={amfQualityLabel}
              hint="«Скорость» кодирует кадр быстрее всего. «Качество» улучшает изображение при том же битрейте и тратит на кадр больше времени."
            >
              <select
                value={draft.amf_quality ?? ""}
                onChange={(e) => change("amf_quality", (e.target.value || null) as AmfQuality | null)}
              >
                <option value="">{tr("Как решит драйвер")}</option>
                {amfQualities.map(([value, text]) => (
                  <option value={value} key={value}>
                    {tr(text)}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              title={amfVbaqLabel}
              hint="Отдаёт больше битов участкам, где глаз заметнее видит потери: тексту, лицам, плавным переходам."
            >
              <select
                value={String(draft.amf_vbaq ?? "")}
                onChange={(e) =>
                  change("amf_vbaq", e.target.value === "" ? null : e.target.value === "true")
                }
              >
                <option value="">{tr("Как решит драйвер")}</option>
                <option value="true">{tr("Включено")}</option>
                <option value="false">{tr("Выключено")}</option>
              </select>
            </Field>
            <Check
              label={amfAv1Label}
              checked={draft.amf_av1}
              onChange={(e) => change("amf_av1", e.target.checked)}
            />
            <p className="hint">
              {tr(
                "Клиент сможет выбрать AV1, если видеокарта его кодирует (Radeon RX 7000 и новее). Поток AV1 с Radeon ещё не проверен на клиентах: при проблемах выключите.",
              )}
            </p>
          </>
        )}
        {group === "nvenc" && (
          <>
            <Field
              title={settingNames.nvenc[1]}
              hint="P1 кодирует быстрее. Более высокие пресеты могут улучшить изображение при том же битрейте."
            >
              <select
                value={draft.preset ?? ""}
                onChange={(e) =>
                  change("preset", e.target.value ? Number(e.target.value) : null)
                }
              >
                <option value="">{tr("Авто (P3)")}</option>
                {[1, 2, 3, 4, 5, 6, 7].map((i) => (
                  <option value={i} key={i}>
                    P{i}
                  </option>
                ))}
              </select>
            </Field>
            {state.capabilities.nvenc_bgra && (
              <Field
                title={nvencInputLabel}
                hint="BGRA доступен для DXGI и HEVC P3 без масштабирования с BT.601 или BT.709. Если режим недоступен, хост использует NV12."
              >
                <select
                  value={draft.nvenc_input}
                  onChange={(e) =>
                    change("nvenc_input", e.target.value === "bgra" ? "bgra" : "nv12")
                  }
                >
                  <option value="nv12">NV12</option>
                  <option value="bgra">BGRA</option>
                </select>
              </Field>
            )}
            <Field
              title={nvencNv12Label}
              hint="Видеопроцессор работает синхронно и проверен дольше всего. Асинхронный режим держит в работе два кадра. Шейдер работает для HEVC SDR на P3, в остальных случаях хост использует видеопроцессор. Если BGRA недоступен, хост использует этот способ."
            >
              <select
                value={draft.nvenc_nv12}
                onChange={(e) => change("nvenc_nv12", e.target.value as NvencNv12)}
              >
                {nv12Paths.map(([value, text]) => (
                  <option value={value} key={value}>
                    {tr(text)}
                  </option>
                ))}
              </select>
            </Field>
            <Field title={settingNames.nvenc[2]}>
              <select
                value={draft.passes}
                onChange={(e) => change("passes", e.target.value)}
              >
                {nvencPasses.map(([v, t]) => (
                  <option key={v} value={v}>
                    {tr(t)}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              title="Spatial AQ"
              hint="Перераспределяет биты между участками кадра при ограниченном битрейте."
            >
              <select
                value={String(draft.spatial_aq ?? "")}
                onChange={(e) =>
                  change(
                    "spatial_aq",
                    e.target.value === "" ? null : e.target.value === "true",
                  )
                }
              >
                <option value="">{tr("Авто")}</option>
                <option value="true">{tr("Включено")}</option>
                <option value="false">{tr("Выключено")}</option>
              </select>
            </Field>
            <Field
              title={settingNames.nvenc[4]}
              hint="0 соответствует одному кадру. Увеличение допускает короткие всплески битрейта."
            >
              <input
                type="number"
                name="vbv"
                value={draft.vbv_increase}
                min={0}
                max={400}
                required
                onChange={(e) => change("vbv_increase", e.target.value)}
              />
            </Field>
          </>
        )}
      </SaveForm>
    </section>
  );
}
