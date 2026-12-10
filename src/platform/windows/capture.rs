//! Capture and encoding: desktop frames from DXGI, Windows Graphics Capture or GDI
//! into NVENC, AMF or Quick Sync, in this process or in a child that owns the GPU.
mod desktop_stream;
pub(super) mod encoder_test;
pub(super) mod frame_pump;
pub(super) mod gdi;
pub(super) mod phase;
pub(super) mod portable_capture;
pub(super) mod ports;
pub(super) mod probe;
pub(super) mod tick;
pub(super) mod tick_server;
pub(super) mod video;

// What capture needs from the rest of the Windows host.
use super::{check_session, display, recent, service};
use desktop_stream::CAPTURE_TIMEOUT;
