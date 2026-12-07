import { tr } from "../../shared/i18n";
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
  return tr(text.text).replace(/\{(\w+)\}/g, (match, name: string) => text.args?.[name] ?? match);
}

/** Short plain-word captions for preset cards in the simple mode. */
export const presetCaption: Record<PresetId, string> = {
  games: "минимум задержки",
  balance: "как задумано",
  quality: "чище картинка",
  text: "резкий текст",
  wifi: "устойчивый поток",
};

const passes: Record<string, string> = {
  auto: "проходы по пресету",
  single: "один проход",
  quarter: "два прохода, ¼",
  full: "два прохода",
};

/** The exact values a preset writes, for the manual mode. */
export function presetFacts(preset: Preset): string[] {
  const f = preset.fields;
  const facts: string[] = [];
  if (preset.nvenc) {
    facts.push(`P${f.nvenc.preset ?? 3}`);
    facts.push(tr(passes[f.nvenc.passes] ?? f.nvenc.passes));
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
      ? tr("до {value} Мбит/с").replace("{value}", String(f.bitrate_limit_mbps))
      : tr("битрейт клиента"),
  );
  if (f.adaptive_bitrate) facts.push(tr("адаптивный битрейт"));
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
  const fec = { mark: `${f.fec_percent}%`, unit: tr("коррекция ошибок") };
  switch (preset.id) {
    case "balance":
      return { mark: tr("Авто"), unit: tr("всё по умолчанию") };
    case "text":
      return { mark: "4:4:4", unit: tr("цвет без потерь") };
    case "wifi":
      return f.bitrate_limit_mbps
        ? { mark: String(f.bitrate_limit_mbps), unit: tr("Мбит/с, потолок") }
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
        f.nvenc_nv12 === "shader" ? "NVENC · шейдер" : f.nvenc.spatial_aq ? "NVENC · AQ" : "NVENC · стандарт";
      return { mark: `P${f.nvenc.preset ?? 3}`, unit: tr(path) };
    }
  }
}
