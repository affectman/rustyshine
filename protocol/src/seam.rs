//! The seam between the protocol and the host that streams: every type that crosses it.
mod input;
mod media;
mod session;
mod video;

pub use crate::audio::AudioLayout;
pub use crate::extensions::{
    ClientMessage, CursorImage, CursorUpdate, DisplayInfo, HostMessage, HostUpdates,
};
pub use crate::feedback::GamepadFeedbackSink;
pub use crate::input::ReceivedInput;
#[cfg(all(windows, feature = "nvenc-rfi"))]
pub use crate::reference_frames::{ReferenceFrame, ReferenceStamp, reference_frames_enabled};
#[cfg(windows)]
pub use crate::windows_trace::{
    DesktopUpdateTrace, FrameClock, InputTrace, VideoQueueTrace, VideoStageTrace,
    record_backpressure_idr,
};
pub use input::*;
pub use media::*;
pub use session::*;
pub use video::*;
