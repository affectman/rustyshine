import type { Ref } from "react";
import {
  amfQualities,
  amfQualityLabel,
  amfVbaqLabel,
  defaultNvenc,
  nv12Paths,
  nvencInputLabel,
  nvencNv12Label,
  nvencPasses,
} from "../../entities/host/encoding";
import {
  defaultExtensions,
  type AmfOptions,
  type AmfQuality,
  type HostState,
  type NvencOptions,
  type Profile,
} from "../../entities/host/model";
import { tr } from "../../shared/i18n";
import { Check, Field } from "../../shared/ui/forms";

export const encodingDefaults = { windows_encoder: null, nvenc: null, nvenc_input: null, nvenc_nv12: null, amf: null };
export const extensionDefaults = { adaptive_bitrate: null, clipboard: null, microphone_output: null };

type NvencDraft = Omit<NvencOptions, "vbv_increase"> & { vbv_increase: string };
type Overrides = Required<Pick<Profile, keyof typeof encodingDefaults | keyof typeof extensionDefaults>>;
export type OverrideDraft = Omit<Overrides, "nvenc"> & { nvenc: NvencDraft | null };

function nvencDraft(settings: NvencOptions): NvencDraft {
  return { ...settings, vbv_increase: String(settings.vbv_increase) };
}

export function overrideDraft(profile: Partial<Profile>): OverrideDraft {
  return {
    windows_encoder: profile.windows_encoder ?? null,
    nvenc: profile.nvenc ? nvencDraft(profile.nvenc) : null,
    nvenc_input: profile.nvenc_input ?? null,
    nvenc_nv12: profile.nvenc_nv12 ?? null,
    amf: profile.amf ? { quality: profile.amf.quality ?? null, vbaq: profile.amf.vbaq ?? null } : null,
    adaptive_bitrate: profile.adaptive_bitrate ?? null,
    clipboard: profile.clipboard ?? null,
    microphone_output: profile.microphone_output ?? null,
  };
}

type Choice<T extends string> = readonly [value: T, label: string];
const translatedChoices = <T extends string>(choices: readonly Choice<T>[]): Choice<T>[] =>
  choices.map(([id, label]) => [id, tr(label)]);
const booleanChoices = translatedChoices([["true", "Включено"], ["false", "Выключено"]]);
const aqChoices = [["", tr("Авто")] as const, ...booleanChoices];
const presets: Choice<string>[] = [
  ["", tr("Авто (P3)")],
  ...Array.from({ length: 7 }, (_, i) => [String(i + 1), `P${i + 1}`] as const),
];
const paths = translatedChoices(nv12Paths);
const passes = translatedChoices(nvencPasses);
const driverChoice = ["", tr("Как решит драйвер")] as const;
const amfModes: Choice<AmfQuality | "">[] = [driverChoice, ...translatedChoices(amfQualities)];
const amfSwitch = [driverChoice, ...booleanChoices];
const inherit = "inherit";
const bool = (value: boolean | null) => value == null ? null : String(value);
const enabled = (flag: boolean) => tr(flag ? "Включено" : "Выключено");
const inheritedLabel = (current: string) => tr("Как в общих (сейчас: {value})").replace("{value}", () => current);

function OverrideMark() {
  return <small className="profile-override">{tr("Переопределено")}</small>;
}

function OverrideSelect<T extends string>({
  title,
  value,
  global,
  choices,
  disabled,
  error,
  mark = true,
  change,
}: {
  title: string;
  value: T | null;
  global: string;
  choices: readonly Choice<T>[];
  disabled?: boolean;
  error?: string;
  mark?: boolean;
  change: (value: T | null) => void;
}) {
  return (
    <Field title={title} error={error}>
      {mark && value !== null && <OverrideMark />}
      <select
        aria-label={tr(title)}
        aria-invalid={error ? true : undefined}
        disabled={disabled}
        value={value ?? inherit}
        onChange={(event) => change(event.target.value === inherit ? null : event.target.value as T)}
      >
        <option value={inherit}>{inheritedLabel(global)}</option>
        {choices.map(([id, label]) => <option value={id} key={id}>{label}</option>)}
        {value !== null && !choices.some(([id]) => id === value) && (
          <option value={value}>{value} · {tr("недоступно")}</option>
        )}
      </select>
    </Field>
  );
}

type BlockProps = {
  state: HostState;
  overrides: OverrideDraft;
  edit: (changes: Partial<OverrideDraft>) => void;
  reset: () => void;
  error: (field: string) => string | undefined;
  detailsRef: Ref<HTMLDetailsElement>;
};

export function EncodingOverrides({ state, overrides, edit, reset, error, detailsRef }: BlockProps) {
  const stream = state.settings.stream;
  const nvenc = overrides.nvenc;
  const general = { ...defaultNvenc, ...stream.nvenc };
  const globalEncoder = stream.windows_encoder ?? "auto";
  const encoders: Choice<string>[] = [
    ["auto", tr("Авто")],
    ...state.capabilities.encoders.map((name) => [name, name] as const),
  ];
  const hasNvenc = state.capabilities.encoders.includes("NVENC");
  const hasAmf = state.capabilities.encoders.includes("AMF");
  const nv12 = state.settings.nvenc_nv12 ?? "video-processor";
  const amf = overrides.amf;
  const generalAmf: Required<AmfOptions> = {
    quality: state.settings.amf?.quality ?? null,
    vbaq: state.settings.amf?.vbaq ?? null,
  };
  function editNvenc(change: Partial<NvencDraft>) {
    if (nvenc) edit({ nvenc: { ...nvenc, ...change } });
  }
  function editAmf(change: AmfOptions) {
    if (amf) edit({ amf: { ...amf, ...change } });
  }
  return (
    <details ref={detailsRef}>
      <summary>{tr("Кодирование")}</summary>
      <OverrideSelect
        title="Кодировщик"
        value={overrides.windows_encoder}
        global={encoders.find(([id]) => id === globalEncoder)?.[1] ?? globalEncoder}
        choices={encoders}
        error={error("windows_encoder")}
        change={(windows_encoder) => edit({ windows_encoder })}
      />
      {hasNvenc && (
        <>
          <Check
            label="Свои параметры NVENC"
            checked={nvenc !== null}
            aria-invalid={error("nvenc") ? true : undefined}
            onChange={(event) => edit({ nvenc: event.target.checked ? nvencDraft(general) : null })}
          />
          {nvenc && <OverrideMark />}
          {error("nvenc") && <small className="field-error" role="alert">{error("nvenc")}</small>}
          <OverrideSelect
            title="Пресет производительности"
            value={nvenc ? String(nvenc.preset ?? "") : null}
            global={`P${general.preset ?? 3}`}
            choices={presets}
            disabled={!nvenc}
            mark={false}
            error={error("nvenc.preset")}
            change={(value) => editNvenc({ preset: value === null ? general.preset : value ? Number(value) : null })}
          />
          <OverrideSelect
            title="Проходы кодирования"
            value={nvenc?.passes ?? null}
            global={passes.find(([id]) => id === general.passes)?.[1] ?? general.passes}
            choices={passes}
            disabled={!nvenc}
            mark={false}
            error={error("nvenc.passes")}
            change={(value) => editNvenc({ passes: value ?? general.passes })}
          />
          <OverrideSelect
            title="Spatial AQ"
            value={nvenc ? bool(nvenc.spatial_aq) ?? "" : null}
            global={general.spatial_aq === null ? tr("Авто") : enabled(general.spatial_aq)}
            choices={aqChoices}
            disabled={!nvenc}
            mark={false}
            error={error("nvenc.spatial_aq")}
            change={(value) => editNvenc({ spatial_aq: value === null ? general.spatial_aq : value ? value === "true" : null })}
          />
          <Field title="Запас буфера VBV, %" error={error("nvenc.vbv_increase")}>
            <input
              aria-invalid={error("nvenc.vbv_increase") ? true : undefined}
              type="number"
              min={0}
              max={400}
              required
              disabled={!nvenc}
              value={nvenc?.vbv_increase ?? ""}
              placeholder={inheritedLabel(`${general.vbv_increase}%`)}
              onChange={(event) => editNvenc({ vbv_increase: event.target.value })}
            />
          </Field>
          <OverrideSelect
            title={nvencInputLabel}
            value={overrides.nvenc_input}
            global={(state.settings.nvenc_input ?? "nv12").toUpperCase()}
            choices={state.capabilities.nvenc_bgra ? [["nv12", "NV12"], ["bgra", "BGRA"]] : [["nv12", "NV12"]]}
            error={error("nvenc_input")}
            change={(nvenc_input) => edit({ nvenc_input })}
          />
          <OverrideSelect
            title={nvencNv12Label}
            value={overrides.nvenc_nv12}
            global={paths.find(([id]) => id === nv12)?.[1] ?? nv12}
            choices={paths}
            error={error("nvenc_nv12")}
            change={(nvenc_nv12) => edit({ nvenc_nv12 })}
          />
        </>
      )}
      {hasAmf && (
        <>
          <Check
            label="Свои параметры AMD AMF"
            checked={amf !== null}
            aria-invalid={error("amf") ? true : undefined}
            onChange={(event) => edit({ amf: event.target.checked ? { ...generalAmf } : null })}
          />
          {amf && <OverrideMark />}
          {error("amf") && <small className="field-error" role="alert">{error("amf")}</small>}
          <OverrideSelect
            title={amfQualityLabel}
            value={amf ? amf.quality ?? "" : null}
            global={amfModes.find(([id]) => id === (generalAmf.quality ?? ""))?.[1] ?? ""}
            choices={amfModes}
            disabled={!amf}
            mark={false}
            error={error("amf.quality")}
            change={(value) => editAmf({ quality: value === null ? generalAmf.quality : value || null })}
          />
          <OverrideSelect
            title={amfVbaqLabel}
            value={amf ? bool(amf.vbaq ?? null) ?? "" : null}
            global={generalAmf.vbaq === null ? driverChoice[1] : enabled(generalAmf.vbaq)}
            choices={amfSwitch}
            disabled={!amf}
            mark={false}
            error={error("amf.vbaq")}
            change={(value) => editAmf({ vbaq: value === null ? generalAmf.vbaq : value ? value === "true" : null })}
          />
        </>
      )}
      <button className="action" type="button" onClick={reset}>{tr("Сбросить к общим")}</button>
    </details>
  );
}

export function ExtensionOverrides({ state, overrides, edit, reset, error, detailsRef }: BlockProps) {
  const general = state.settings.extensions ?? defaultExtensions;
  const audio = state.capabilities.audio_outputs;
  const mic = general.microphone_output;
  const globalMicrophone = mic ? audio.find((device) => device.id === mic)?.name ?? mic : tr("Выключен");
  return (
    <details ref={detailsRef}>
      <summary>{tr("Расширения")}</summary>
      <OverrideSelect
        title="Адаптивный битрейт"
        value={bool(overrides.adaptive_bitrate)}
        global={enabled(general.adaptive_bitrate)}
        choices={booleanChoices}
        error={error("adaptive_bitrate")}
        change={(value) => edit({ adaptive_bitrate: value === null ? null : value === "true" })}
      />
      <OverrideSelect
        title="Общий буфер обмена"
        value={bool(overrides.clipboard)}
        global={general.clipboard ? enabled(true) : tr("Только передача файлов с подтверждением")}
        choices={booleanChoices}
        error={error("clipboard")}
        change={(value) => edit({ clipboard: value === null ? null : value === "true" })}
      />
      <OverrideSelect
        title="Микрофон клиента"
        value={overrides.microphone_output}
        global={globalMicrophone}
        choices={[["", tr("Выключен")], ...audio.map(({ id, name }) => [id, name] as const)]}
        error={error("microphone_output")}
        change={(microphone_output) => edit({ microphone_output })}
      />
      <button className="action" type="button" onClick={reset}>{tr("Сбросить к общим")}</button>
    </details>
  );
}
