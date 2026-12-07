//! What differs between the H.264, HEVC and AV1 encoders of AMF: the component, the
//! name of every property and the values of a few enumerations. The names are those
//! of the vendored SDK headers `VideoEncoderVCE.h`, `VideoEncoderHEVC.h` and
//! `VideoEncoderAV1.h`.
use super::sys::{
    AMF_VIDEO_ENCODER_AV1_ALIGNMENT_MODE_NO_RESTRICTIONS,
    AMF_VIDEO_ENCODER_AV1_FORCE_FRAME_TYPE_KEY, AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE_KEY,
    AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_BALANCED, AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_QUALITY,
    AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_SPEED, AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_METHOD_CBR,
    AMF_VIDEO_ENCODER_AV1_USAGE_ULTRA_LOW_LATENCY, AMF_VIDEO_ENCODER_HEVC_OUTPUT_DATA_TYPE_IDR,
    AMF_VIDEO_ENCODER_HEVC_PICTURE_TYPE_IDR, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_BALANCED,
    AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_QUALITY, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_SPEED,
    AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD_CBR, AMF_VIDEO_ENCODER_HEVC_USAGE_ULTRA_LOW_LATENCY,
    AMF_VIDEO_ENCODER_OUTPUT_DATA_TYPE_IDR, AMF_VIDEO_ENCODER_PICTURE_TYPE_IDR,
    AMF_VIDEO_ENCODER_QUALITY_PRESET_BALANCED, AMF_VIDEO_ENCODER_QUALITY_PRESET_QUALITY,
    AMF_VIDEO_ENCODER_QUALITY_PRESET_SPEED, AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD_CBR,
    AMF_VIDEO_ENCODER_USAGE_ULTRA_LOW_LATENCY, Property, property,
};
use rustyshine_protocol::seam::{AmfQuality, VideoFormat};
use windows::core::{PCWSTR, w};

/// How a codec writes whether its samples use the full range.
#[derive(Clone, Copy)]
pub(super) enum Range {
    /// A boolean property.
    Flag(Property),
    /// An integer property: 0 for the studio range, 1 for the full range.
    Nominal(Property),
}

/// How a codec turns adaptive quantization on and off.
#[derive(Clone, Copy)]
pub(super) enum Aq {
    /// A boolean property (VBAQ).
    Flag(Property),
    /// An integer mode: 0 for none, 1 for content adaptive (AV1's CAQ).
    Mode(Property),
}

impl Aq {
    pub(super) fn property(self) -> Property {
        match self {
            Self::Flag(property) | Self::Mode(property) => property,
        }
    }
}

pub(super) struct Codec {
    /// The codec's name in the log.
    pub label: &'static str,
    pub component: PCWSTR,
    pub usage: Property,
    pub ultra_low_latency: i64,
    pub frame_size: Property,
    pub frame_rate: Property,
    pub rate_control: Property,
    pub cbr: i64,
    pub target_bitrate: Property,
    pub max_references: Property,
    pub range: Range,
    pub color_profile: Property,
    pub color_primaries: Property,
    pub color_transfer: Property,
    pub vbv_size: Property,
    pub profile: Property,
    /// AV1 has none here: the driver chooses its level, as NVENC does.
    pub level: Option<Property>,
    /// HEVC only: the Main or the High tier.
    pub tier: Option<Property>,
    /// HEVC and AV1: 8 or 10 bits a sample.
    pub bit_depth: Option<Property>,
    /// The property that spaces key frames, and the value that means none but the
    /// ones the host asks for.
    pub key_frames: (Property, i64),
    pub skip_frames: Property,
    pub quality_preset: Property,
    /// The values of `quality_preset` for Speed, Balanced and Quality.
    pub qualities: [i64; 3],
    pub aq: Aq,
    pub enforce_hrd: Property,
    pub query_timeout: Property,
    pub force_picture: Property,
    pub idr_picture: i64,
    /// What makes a key frame carry its parameter sets.
    pub headers: &'static [Property],
    pub output_type: Property,
    pub idr_output: i64,
    /// AV1 only: which picture sizes the encoder takes, and the value for any size.
    pub alignment: Option<(Property, i64)>,
    pub cap_max_level: Property,
    pub cap_instances: Property,
    pub cap_query_timeout: Option<Property>,
}

/// The driver's internal low-latency mode has one name for H.264 and HEVC.
pub(super) const LOW_LATENCY: Property = property!("LowLatencyInternal");

pub(super) const H264: Codec = Codec {
    label: "H.264",
    component: w!("AMFVideoEncoderVCE_AVC"),
    usage: property!("Usage"),
    ultra_low_latency: AMF_VIDEO_ENCODER_USAGE_ULTRA_LOW_LATENCY as i64,
    frame_size: property!("FrameSize"),
    frame_rate: property!("FrameRate"),
    rate_control: property!("RateControlMethod"),
    cbr: AMF_VIDEO_ENCODER_RATE_CONTROL_METHOD_CBR as i64,
    target_bitrate: property!("TargetBitrate"),
    max_references: property!("MaxNumRefFrames"),
    range: Range::Flag(property!("FullRangeColor")),
    color_profile: property!("OutColorProfile"),
    color_primaries: property!("OutColorPrimaries"),
    color_transfer: property!("OutColorTransferChar"),
    vbv_size: property!("VBVBufferSize"),
    profile: property!("Profile"),
    level: Some(property!("ProfileLevel")),
    tier: None,
    bit_depth: None,
    key_frames: (property!("IDRPeriod"), 0),
    skip_frames: property!("RateControlSkipFrameEnable"),
    quality_preset: property!("QualityPreset"),
    qualities: [
        AMF_VIDEO_ENCODER_QUALITY_PRESET_SPEED as i64,
        AMF_VIDEO_ENCODER_QUALITY_PRESET_BALANCED as i64,
        AMF_VIDEO_ENCODER_QUALITY_PRESET_QUALITY as i64,
    ],
    aq: Aq::Flag(property!("EnableVBAQ")),
    enforce_hrd: property!("EnforceHRD"),
    query_timeout: property!("QueryTimeout"),
    force_picture: property!("ForcePictureType"),
    idr_picture: AMF_VIDEO_ENCODER_PICTURE_TYPE_IDR as i64,
    headers: &[property!("InsertSPS"), property!("InsertPPS")],
    output_type: property!("OutputDataType"),
    idr_output: AMF_VIDEO_ENCODER_OUTPUT_DATA_TYPE_IDR as i64,
    alignment: None,
    cap_max_level: property!("MaxLevel"),
    cap_instances: property!("NumOfHwInstances"),
    cap_query_timeout: Some(property!("QueryTimeoutSupport")),
};

pub(super) const HEVC: Codec = Codec {
    label: "HEVC",
    component: w!("AMFVideoEncoderHW_HEVC"),
    usage: property!("HevcUsage"),
    ultra_low_latency: AMF_VIDEO_ENCODER_HEVC_USAGE_ULTRA_LOW_LATENCY as i64,
    frame_size: property!("HevcFrameSize"),
    frame_rate: property!("HevcFrameRate"),
    rate_control: property!("HevcRateControlMethod"),
    cbr: AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD_CBR as i64,
    target_bitrate: property!("HevcTargetBitrate"),
    max_references: property!("HevcMaxNumRefFrames"),
    range: Range::Nominal(property!("HevcNominalRange")),
    color_profile: property!("HevcOutColorProfile"),
    color_primaries: property!("HevcOutColorPrimaries"),
    color_transfer: property!("HevcOutColorTransferChar"),
    vbv_size: property!("HevcVBVBufferSize"),
    profile: property!("HevcProfile"),
    level: Some(property!("HevcProfileLevel")),
    tier: Some(property!("HevcTier")),
    bit_depth: Some(property!("HevcColorBitDepth")),
    // "0 means no IDR will be inserted": only the first and the requested ones.
    key_frames: (property!("HevcGOPSPerIDR"), 0),
    skip_frames: property!("HevcRateControlSkipFrameEnable"),
    quality_preset: property!("HevcQualityPreset"),
    qualities: [
        AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_SPEED as i64,
        AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_BALANCED as i64,
        AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_QUALITY as i64,
    ],
    aq: Aq::Flag(property!("HevcEnableVBAQ")),
    enforce_hrd: property!("HevcEnforceHRD"),
    query_timeout: property!("HevcQueryTimeout"),
    force_picture: property!("HevcForcePictureType"),
    idr_picture: AMF_VIDEO_ENCODER_HEVC_PICTURE_TYPE_IDR as i64,
    headers: &[property!("HevcInsertHeader")],
    output_type: property!("HevcOutputDataType"),
    idr_output: AMF_VIDEO_ENCODER_HEVC_OUTPUT_DATA_TYPE_IDR as i64,
    alignment: None,
    cap_max_level: property!("HevcMaxLevel"),
    cap_instances: property!("HevcNumOfHwInstances"),
    cap_query_timeout: Some(property!("HevcQueryTimeoutSupport")),
};

pub(super) const AV1: Codec = Codec {
    label: "AV1",
    component: w!("AMFVideoEncoderHW_AV1"),
    usage: property!("Av1Usage"),
    ultra_low_latency: AMF_VIDEO_ENCODER_AV1_USAGE_ULTRA_LOW_LATENCY as i64,
    frame_size: property!("Av1FrameSize"),
    frame_rate: property!("Av1FrameRate"),
    rate_control: property!("Av1RateControlMethod"),
    cbr: AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_METHOD_CBR as i64,
    target_bitrate: property!("Av1TargetBitrate"),
    max_references: property!("Av1MaxNumRefFrames"),
    range: Range::Flag(property!("Av1NominalRange")),
    color_profile: property!("Av1OutputColorProfile"),
    color_primaries: property!("Av1OutputColorPrimaries"),
    color_transfer: property!("Av1OutputColorTransferChar"),
    vbv_size: property!("Av1VBVBufferSize"),
    profile: property!("Av1Profile"),
    level: None,
    tier: None,
    bit_depth: Some(property!("Av1ColorBitDepth")),
    // "If 0, key frame will be inserted at first frame only."
    key_frames: (property!("Av1GOPSize"), 0),
    skip_frames: property!("Av1RateControlSkipFrameEnable"),
    quality_preset: property!("Av1QualityPreset"),
    qualities: [
        AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_SPEED as i64,
        AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_BALANCED as i64,
        AMF_VIDEO_ENCODER_AV1_QUALITY_PRESET_QUALITY as i64,
    ],
    aq: Aq::Mode(property!("Av1AQMode")),
    enforce_hrd: property!("Av1EnforceHRD"),
    query_timeout: property!("Av1QueryTimeout"),
    force_picture: property!("Av1ForceFrameType"),
    idr_picture: AMF_VIDEO_ENCODER_AV1_FORCE_FRAME_TYPE_KEY as i64,
    headers: &[property!("Av1ForceInsertSequenceHeader")],
    output_type: property!("Av1OutputFrameType"),
    idr_output: AMF_VIDEO_ENCODER_AV1_OUTPUT_FRAME_TYPE_KEY as i64,
    // The first AV1 encoders took only sizes in whole 64×16 blocks: 1080 rows are not.
    alignment: Some((
        property!("Av1AlignmentMode"),
        AMF_VIDEO_ENCODER_AV1_ALIGNMENT_MODE_NO_RESTRICTIONS as i64,
    )),
    cap_max_level: property!("Av1MaxLevel"),
    cap_instances: property!("Av1CapNumOfHwInstances"),
    cap_query_timeout: None,
};

impl Codec {
    /// The encoder of a stream format, if AMF encodes it here.
    pub(super) fn of(format: VideoFormat) -> Option<&'static Self> {
        match format {
            VideoFormat::H264 => Some(&H264),
            VideoFormat::Hevc | VideoFormat::HevcMain10 => Some(&HEVC),
            VideoFormat::Av1 => Some(&AV1),
            _ => None,
        }
    }

    pub(super) fn quality(&self, quality: AmfQuality) -> i64 {
        let [speed, balanced, best] = self.qualities;
        match quality {
            AmfQuality::Speed => speed,
            AmfQuality::Balanced => balanced,
            AmfQuality::Quality => best,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_codec_names_its_own_properties() {
        assert!(Codec::of(VideoFormat::Hevc444).is_none());
        let h264 = Codec::of(VideoFormat::H264).unwrap();
        let hevc = Codec::of(VideoFormat::HevcMain10).unwrap();
        let av1 = Codec::of(VideoFormat::Av1).unwrap();
        assert_eq!(
            (h264.label, hevc.label, av1.label),
            ("H.264", "HEVC", "AV1")
        );
        assert_eq!(h264.target_bitrate.label, "TargetBitrate");
        assert_eq!(hevc.target_bitrate.label, "HevcTargetBitrate");
        assert_eq!(av1.target_bitrate.label, "Av1TargetBitrate");
        // The three SDK headers number the quality presets differently.
        assert_eq!(h264.quality(AmfQuality::Speed), 1);
        assert_eq!(h264.quality(AmfQuality::Quality), 2);
        assert_eq!(hevc.quality(AmfQuality::Speed), 10);
        assert_eq!(hevc.quality(AmfQuality::Quality), 0);
        assert_eq!(av1.quality(AmfQuality::Speed), 100);
        assert_eq!(av1.quality(AmfQuality::Quality), 30);
        assert_eq!(hevc.headers.len(), 1);
        assert!(hevc.tier.is_some() && h264.tier.is_none() && av1.tier.is_none());
        assert!(av1.level.is_none() && av1.alignment.is_some());
        assert!(matches!(av1.aq, Aq::Mode(_)) && matches!(hevc.aq, Aq::Flag(_)));
    }
}
