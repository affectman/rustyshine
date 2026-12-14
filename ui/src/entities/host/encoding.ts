import type { AmfQuality, NvencNv12, NvencOptions } from "./model";
import type { MessageId } from "../../shared/i18n";

export const amfQualityLabel = "host.encoder_mode";
export const amfAv1Label = "host.av1_experimental";
export const amfVbaqLabel = "host.adaptive_quantization_vbaq";
export const amfQualities: [AmfQuality, MessageId][] = [
  ["speed", "host.speed"],
  ["balanced", "host.balanced"],
  ["quality", "common.quality"],
];
/** The mode of an AMF preset or setting in the words the panel uses for it. */
export const amfShort: Record<AmfQuality | "driver", MessageId> = {
  speed: "host.amf_speed",
  balanced: "host.amf_balanced",
  quality: "host.amf_quality",
  driver: "host.amf_driver_default",
};

export const nvencInputLabel = "host.nvenc_input_format";
export const nvencNv12Label = "host.nv12_preparation";
export const nv12Paths: [NvencNv12, MessageId][] = [
  ["video-processor", "host.video_processor"],
  ["async-video-processor", "host.video_processor_asynchronous"],
  ["shader", "host.shader"],
];
export const nvencPasses = [
  ["auto", "common.auto"],
  ["single", "host.single"],
  ["quarter", "host.two_quarter_resolution"],
  ["full", "host.two_full_resolution"],
] as const;
export const defaultNvenc: NvencOptions = {
  preset: null,
  passes: "auto",
  spatial_aq: null,
  vbv_increase: 0,
};
