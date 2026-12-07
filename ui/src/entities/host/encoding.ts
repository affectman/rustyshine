import type { AmfQuality, NvencNv12, NvencOptions } from "./model";

export const amfQualityLabel = "Режим кодировщика";
export const amfAv1Label = "AV1 (эксперимент)";
export const amfVbaqLabel = "Адаптивное квантование (VBAQ)";
export const amfQualities: [AmfQuality, string][] = [
  ["speed", "Скорость"],
  ["balanced", "Баланс"],
  ["quality", "Качество"],
];
/** The mode of an AMF preset or setting in the words the panel uses for it. */
export const amfShort: Record<AmfQuality | "driver", string> = {
  speed: "AMF · скорость",
  balanced: "AMF · баланс",
  quality: "AMF · качество",
  driver: "AMF · режим драйвера",
};

export const nvencInputLabel = "Формат входа NVENC";
export const nvencNv12Label = "Подготовка NV12";
export const nv12Paths: [NvencNv12, string][] = [
  ["video-processor", "Видеопроцессор"],
  ["async-video-processor", "Видеопроцессор, асинхронно"],
  ["shader", "Шейдер"],
];
export const nvencPasses = [
  ["auto", "Авто"],
  ["single", "Один"],
  ["quarter", "Два, четверть разрешения"],
  ["full", "Два, полное разрешение"],
] as const;
export const defaultNvenc: NvencOptions = {
  preset: null,
  passes: "auto",
  spatial_aq: null,
  vbv_increase: 0,
};
