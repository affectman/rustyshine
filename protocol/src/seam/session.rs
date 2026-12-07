//! What the protocol server tells the host about a session.
use super::{AudioLayout, MediaInput, ReceivedInput, VideoStreamContext};
use crossbeam_channel::Receiver;

// One event per launch: boxing the stream pipes would buy nothing.
#[allow(clippy::large_enum_variant)]
pub enum SessionEvent {
    Reserved {
        previous: Option<u64>,
        generation: u64,
    },
    StreamsStarted {
        generation: u64,
        owner: String,
        application_id: i32,
        play_audio_on_host: bool,
        audio_layout: AudioLayout,
        video: VideoStreamContext,
        pipes: MediaInput,
        input: Receiver<ReceivedInput>,
    },
    Interrupted {
        generation: u64,
    },
    /// Another paired device took over the reserved session; the game continues.
    OwnerChanged {
        generation: u64,
        from: String,
        to: String,
    },
    Stopped {
        generation: u64,
    },
}
