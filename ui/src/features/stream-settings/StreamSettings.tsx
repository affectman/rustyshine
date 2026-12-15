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
const timing = "stream.applies_on_next_connection";
export const settingNames = {
  input: ["stream.remote_input", "common.keyboard", "common.mouse", "common.gamepad"],
  quality: [
    "common.connection_quality",
    "common.video_bitrate_limit_mbps",
    "common.video_redundancy_fec",
  ],
  nvenc: [
    "stream.nvidia_nvenc",
    "common.performance_preset",
    "common.encoding_passes",
    "stream.spatial_aq",
    "common.vbv_buffer_increase",
  ],
  amf: ["common.amd_amf", amfQualityLabel, amfVbaqLabel, amfAv1Label],
  windows: ["common.encoder", "stream.gpu"],
  linux: ["common.encoder", "stream.h_264"],
} as const;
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
              hint="stream.0_uses_bitrate_requested_by_moonlight"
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
              hint="stream.repair_packets_help_recover_lost_data"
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
            title="stream.gpu"
            hint="stream.auto_uses_adapter_driving_selected_display"
          >
            <select
              value={draft.windows_encoder}
              onChange={(e) => change("windows_encoder", e.target.value)}
            >
              <option value="auto">{tr("common.auto")}</option>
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
          <Field title="stream.h_264">
            <select
              value={draft.linux_encoder}
              onChange={(e) => change("linux_encoder", e.target.value)}
            >
              <option value="auto">{tr("common.auto")}</option>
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
              hint="stream.speed_encodes_frame_fastest_quality_improves"
            >
              <select
                value={draft.amf_quality ?? ""}
                onChange={(e) => change("amf_quality", (e.target.value || null) as AmfQuality | null)}
              >
                <option value="">{tr("common.driver_default")}</option>
                {amfQualities.map(([value, text]) => (
                  <option value={value} key={value}>
                    {tr(text)}
                  </option>
                ))}
              </select>
            </Field>
            <Field
              title={amfVbaqLabel}
              hint="stream.gives_more_bits_to_areas_where"
            >
              <select
                value={String(draft.amf_vbaq ?? "")}
                onChange={(e) =>
                  change("amf_vbaq", e.target.value === "" ? null : e.target.value === "true")
                }
              >
                <option value="">{tr("common.driver_default")}</option>
                <option value="true">{tr("common.on")}</option>
                <option value="false">{tr("common.off")}</option>
              </select>
            </Field>
            <Check
              label={amfAv1Label}
              checked={draft.amf_av1}
              onChange={(e) => change("amf_av1", e.target.checked)}
            />
            <p className="hint">
              {tr(
                "stream.client_can_choose_av1_when_graphics",
              )}
            </p>
          </>
        )}
        {group === "nvenc" && (
          <>
            <Field
              title={settingNames.nvenc[1]}
              hint="stream.p1_encodes_fastest_higher_presets_can"
            >
              <select
                value={draft.preset ?? ""}
                onChange={(e) =>
                  change("preset", e.target.value ? Number(e.target.value) : null)
                }
              >
                <option value="">{tr("common.auto_p3")}</option>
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
                hint="stream.bgra_is_available_with_dxgi_and"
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
              hint="stream.video_processor_runs_synchronously_and_is"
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
              title="stream.spatial_aq"
              hint="stream.redistributes_bits_across_frame_when_bitrate"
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
                <option value="">{tr("common.auto")}</option>
                <option value="true">{tr("common.on")}</option>
                <option value="false">{tr("common.off")}</option>
              </select>
            </Field>
            <Field
              title={settingNames.nvenc[4]}
              hint="stream.0_uses_single_frame_buffer_larger"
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
