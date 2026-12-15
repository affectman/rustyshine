import { tr, trHost, type MessageId } from "../../shared/i18n";
import { amfShort } from "./encoding";
import type { AmfOptions, NvencInput, NvencNv12, NvencOptions } from "./model";

/** Mirrors src/host/tuning.rs. */
export type PresetId = "games" | "balance" | "quality" | "text" | "wifi";
export type TuningFields = {
  bitrate_limit_mbps: number;
  fec_percent: number;
  adaptive_bitrate: boolean;
  nvenc: NvencOptions;
  nvenc_input: NvencInput;
  nvenc_nv12: NvencNv12;
  amf: AmfOptions;
};
export type HostText = { text: string; args?: Record<string, string> };
export type Preset = {
  id: PresetId;
  name: string;
  summary: string;
  fields: TuningFields;
  /** The NVENC fields belong to the preset: the host streams on NVENC. */
  nvenc: boolean;
  /** The AMF fields belong to the preset: the host streams on AMD AMF. */
  amf: boolean;
  desktop_idle: boolean;
  available: boolean;
  unavailable_reason: string | null;
  measured: boolean;
  notes: HostText[];
};
export type Current = { id: PresetId; exact: boolean } | null;
export type Tuning = {
  presets: Preset[];
  device_presets: Preset[];
  measured: boolean;
  host: {
    current: Current;
    recommended: PresetId;
    reasons: HostText[];
    fields: TuningFields;
  };
  devices: Record<string, { current: Current | "inherit"; fields: TuningFields }>;
};

/** Translate a host template, then substitute its arguments. */
export function hostText(text: HostText) {
  return trHost(text.text).replace(/\{(\w+)\}/g, (match, name: string) => text.args?.[name] ?? match);
}

/** Short plain-word captions for preset cards in the simple mode. */
export const presetCaption: Record<PresetId, MessageId> = {
  games: "host.lowest_latency",
  balance: "host.as_designed",
  quality: "host.cleaner_picture",
  text: "host.crisp_text",
  wifi: "host.steady_stream",
};

const passes: Partial<Record<string, MessageId>> = {
  auto: "host.passes_from_preset",
  single: "host.one_pass",
  quarter: "host.two_passes_quarter",
  full: "host.two_passes",
};

/** The exact values a preset writes, for the manual mode. */
export function presetFacts(preset: Preset): string[] {
  const f = preset.fields;
  const facts: string[] = [];
  if (preset.nvenc) {
    facts.push(`P${f.nvenc.preset ?? 3}`);
    const pass = passes[f.nvenc.passes];
    facts.push(pass ? tr(pass) : f.nvenc.passes);
    if (f.nvenc.spatial_aq) facts.push("Spatial AQ");
    if (f.nvenc.vbv_increase) facts.push(`VBV +${f.nvenc.vbv_increase}%`);
    facts.push(f.nvenc_input === "bgra" ? "BGRA" : nv12Short[f.nvenc_nv12]);
  }
  if (preset.amf) {
    facts.push(tr(amfShort[f.amf.quality ?? "driver"]));
    if (f.amf.vbaq) facts.push("VBAQ");
  }
  facts.push(`FEC ${f.fec_percent}%`);
  facts.push(
    f.bitrate_limit_mbps
      ? tr("host.up_to_value_mbps").replace("{value}", String(f.bitrate_limit_mbps))
      : tr("host.client_bitrate"),
  );
  if (f.adaptive_bitrate) facts.push(tr("host.adaptive_bitrate"));
  return facts;
}

const nv12Short: Record<NvencNv12, string> = {
  "video-processor": "NV12 · VP",
  "async-video-processor": "NV12 · VP async",
  shader: "NV12 · shader",
};

/** The big mark on a preset card and the line under it. */
export function presetMark(preset: Preset): { mark: string; unit: string } {
  const f = preset.fields;
  const fec = { mark: `${f.fec_percent}%`, unit: tr("host.error_correction") };
  switch (preset.id) {
    case "balance":
      return { mark: tr("common.auto"), unit: tr("host.all_defaults") };
    case "text":
      return { mark: "4:4:4", unit: tr("host.full_color") };
    case "wifi":
      return f.bitrate_limit_mbps
        ? { mark: String(f.bitrate_limit_mbps), unit: tr("host.mbps_ceiling") }
        : fec;
    default: {
      if (preset.amf) {
        // The mark is the encoder mode; the line under it says what else the preset turns on.
        const mode = amfShort[f.amf.quality ?? "driver"];
        return { mark: "AMF", unit: tr(mode).replace(/^AMF · /, "") + (f.amf.vbaq ? " · VBAQ" : "") };
      }
      if (!preset.nvenc) return fec;
      // The mark is the NVENC preset; the line under it says what else differs.
      const path =
        f.nvenc_nv12 === "shader" ? "host.nvenc_shader" : f.nvenc.spatial_aq ? "host.nvenc_aq" : "host.nvenc_standard";
      return { mark: `P${f.nvenc.preset ?? 3}`, unit: tr(path) };
    }
  }
}
