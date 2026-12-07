use std::{ffi::c_void, thread};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_FAIL, E_UNEXPECTED, GetLastError, HANDLE, HMODULE, LUID, WAIT_EVENT,
            WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device,
            },
            Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory4},
        },
        System::Threading::{
            AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, INFINITE,
            SetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
    },
    core::{HRESULT, Interface, PCWSTR, w},
};

use crate::{
    monitor::{self, Identity, MonitorMode},
    session::ffi::DescriptionView,
};

const E_PENDING: HRESULT = HRESULT(0x8000_000a_u32 as i32);
/// Large enough for any EDID the driver generates; IddCx hands back the same bytes.
const MAX_DESCRIPTION: usize = 128 * 8;

unsafe extern "C" {
    fn rs_publish_monitor(adapter: *mut c_void, description: *const DescriptionView) -> i32;
    fn rs_bind_swapchain(swapchain: *mut c_void, device: *mut c_void) -> HRESULT;
    fn rs_process_frame(
        swapchain: *mut c_void,
        hdr_state: *mut c_void,
        use_buffer2: u32,
    ) -> HRESULT;
    fn rs_release_hdr_state(hdr_state: *mut c_void);
    fn rs_delete_swapchain(swapchain: *mut c_void);
    fn rs_trace_frame_status(step: PCWSTR, adapter: LUID, status: HRESULT, frames: u64);
}

fn trace_frame_status(step: PCWSTR, adapter: LUID, status: HRESULT, frames: u64) {
    // SAFETY: every caller passes a static, null-terminated wide string.
    unsafe { rs_trace_frame_status(step, adapter, status, frames) };
}

/// Announce the persistent monitor `RSV0001` with the catalog of `profile`.
#[unsafe(no_mangle)]
extern "C" fn rs_monitor_arrive(adapter: *mut c_void, profile: u32) -> i32 {
    let description = monitor::describe(profile, Identity::Persistent, None)
        .expect("the catalog needs no generated timing");
    let view = DescriptionView::transfer(description);
    // SAFETY: IddCx supplies the initialized adapter. The shim takes the description on every path.
    unsafe { rs_publish_monitor(adapter, &view) }
}

/// Parse a monitor description for IddCx, which passes no monitor context.
/// Writes the modes when `capacity` holds them all and returns 1 for a valid
/// Rustyshine EDID, 0 otherwise. `count` is set either way.
#[unsafe(no_mangle)]
extern "C" fn rs_describe_modes(
    data: *const u8,
    size: u32,
    output: *mut MonitorMode,
    capacity: u32,
    count: &mut u32,
    hdr: &mut u32,
) -> u32 {
    *count = 0;
    *hdr = 0;
    let size = size as usize;
    if data.is_null() || size == 0 || size > MAX_DESCRIPTION {
        return 0;
    }
    // SAFETY: IddCx supplies a readable buffer of DataSize bytes for the parse callback.
    let description = unsafe { std::slice::from_raw_parts(data, size) };
    let Some(parsed) = monitor::parse(description) else {
        return 0;
    };
    *count = parsed.modes.len() as u32;
    *hdr = u32::from(parsed.hdr);
    if !output.is_null() && capacity as usize >= parsed.modes.len() {
        // SAFETY: the caller's buffer holds `capacity` modes.
        unsafe { std::ptr::copy_nonoverlapping(parsed.modes.as_ptr(), output, parsed.modes.len()) };
    }
    1
}

struct StopEvent(HANDLE);

impl Drop for StopEvent {
    fn drop(&mut self) {
        // SAFETY: this event is owned here, and the frame thread has joined if it started.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct FrameWorker {
    stop: StopEvent,
    thread: thread::JoinHandle<()>,
}

struct HdrFrameRef(usize);

impl Drop for HdrFrameRef {
    fn drop(&mut self) {
        // SAFETY: this guard owns a single C++ reference, or a null pointer for SDR.
        unsafe { rs_release_hdr_state(self.0 as *mut c_void) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn rs_start_frames(
    swapchain: *mut c_void,
    available: HANDLE,
    adapter: LUID,
    hdr_state: *mut c_void,
    use_buffer2: u32,
) -> *mut c_void {
    let hdr = HdrFrameRef(hdr_state as usize);
    // SAFETY: a fresh, initially unsignalled manual-reset event with default security.
    let stop = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(stop) => StopEvent(stop),
        Err(error) => {
            trace_frame_status(w!("FrameWorker/CreateEvent"), adapter, error.code(), 0);
            return std::ptr::null_mut();
        }
    };
    // The framework handles are transferred to the worker. The C callback joins it before cleanup.
    let swapchain = swapchain as usize;
    let available = available.0 as usize;
    let stop_token = stop.0.0 as usize;
    let thread = thread::Builder::new()
        .name("rustyshine-vdisplay-frames".into())
        .spawn(move || {
            let swapchain = Swapchain(swapchain as *mut c_void);
            let available = HANDLE(available as *mut c_void);
            let stop = HANDLE(stop_token as *mut c_void);
            swapchain.drain(adapter, available, stop, &hdr, use_buffer2);
        });
    match thread {
        Ok(thread) => Box::into_raw(Box::new(FrameWorker { stop, thread })).cast(),
        Err(error) => {
            let status = error
                .raw_os_error()
                .map_or(E_FAIL, |code| HRESULT::from_win32(code as u32));
            trace_frame_status(w!("FrameWorker/Spawn"), adapter, status, 0);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rs_stop_frames(worker: *mut FrameWorker) {
    // SAFETY: the monitor context passes back its sole worker pointer once and clears the slot.
    let FrameWorker { stop, thread } = *unsafe { Box::from_raw(worker) };
    // SAFETY: the owned event remains live until the thread has joined.
    let _ = unsafe { SetEvent(stop.0) };
    let _ = thread.join();
}

struct Swapchain(*mut c_void);

#[derive(Debug, PartialEq, Eq)]
enum WaitDecision {
    Continue,
    Stop,
    Failed(WAIT_EVENT),
}

fn wait_decision(result: WAIT_EVENT, resume: WAIT_EVENT) -> WaitDecision {
    match result {
        WAIT_OBJECT_0 => WaitDecision::Stop,
        event if event == resume => WaitDecision::Continue,
        unexpected => WaitDecision::Failed(unexpected),
    }
}

fn continue_after_wait(result: WAIT_EVENT, resume: WAIT_EVENT, adapter: LUID, frames: u64) -> bool {
    match wait_decision(result, resume) {
        WaitDecision::Continue => true,
        WaitDecision::Stop => {
            trace_frame_status(w!("FrameWorker/Stopped"), adapter, HRESULT(0), frames);
            false
        }
        WaitDecision::Failed(event) => {
            let status = if event == WAIT_FAILED {
                // SAFETY: this is the thread that just called the failed Win32 wait.
                HRESULT::from_win32(unsafe { GetLastError() }.0)
            } else {
                E_UNEXPECTED
            };
            trace_frame_status(w!("FrameWorker/Wait"), adapter, status, frames);
            false
        }
    }
}

impl Swapchain {
    fn drain(
        &self,
        adapter: LUID,
        available: HANDLE,
        stop: HANDLE,
        hdr: &HdrFrameRef,
        use_buffer2: u32,
    ) {
        let device = match create_device(adapter) {
            Ok(device) => device,
            Err(error) => {
                trace_frame_status(w!("FrameWorker/CreateD3D11"), adapter, error.code(), 0);
                return;
            }
        };
        // SAFETY: AssignSwapChain transfers this swapchain to the worker; device is a live IDXGIDevice.
        let binding = unsafe { rs_bind_swapchain(self.0, device.as_raw()) };
        if binding.is_err() {
            trace_frame_status(w!("FrameWorker/BindSwapchain"), adapter, binding, 0);
            return;
        }

        // Present-to-capture latency depends on draining promptly under load, as in IddSample.
        let _mmcss = Mmcss::join(adapter);
        let mut frames = 0;
        let next_frame = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
        // SAFETY: stop stays owned until join, and IddCx keeps the borrowed frame event
        // live until the driver deletes the swapchain. Both waits run on this worker.
        while continue_after_wait(
            unsafe { WaitForSingleObject(stop, 0) },
            WAIT_TIMEOUT,
            adapter,
            frames,
        ) {
            // SAFETY: the worker owns the swapchain and a live HDR state reference.
            let result = unsafe { rs_process_frame(self.0, hdr.0 as *mut c_void, use_buffer2) };
            if result == E_PENDING {
                // WaitForMultipleObjects returns the lowest signalled index, so stop stays first.
                let result = unsafe { WaitForMultipleObjects(&[stop, available], false, INFINITE) };
                if !continue_after_wait(result, next_frame, adapter, frames) {
                    return;
                }
            } else if result.is_err() {
                trace_frame_status(w!("FrameWorker/ProcessFrame"), adapter, result, frames);
                return;
            } else {
                frames += 1;
                if frames == 1 {
                    trace_frame_status(w!("FrameWorker/FirstFrame"), adapter, HRESULT(0), frames);
                }
            }
        }
    }
}

/// Membership of the Multimedia Class Scheduler "Distribution" task for this thread.
struct Mmcss(HANDLE);

impl Mmcss {
    fn join(adapter: LUID) -> Option<Self> {
        let mut task = 0;
        // SAFETY: a static task name and a local index; the handle is reverted on drop.
        match unsafe { AvSetMmThreadCharacteristicsW(w!("Distribution"), &mut task) } {
            Ok(handle) => Some(Self(handle)),
            Err(error) => {
                trace_frame_status(w!("FrameWorker/MMCSS"), adapter, error.code(), 0);
                None
            }
        }
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on this thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        // SAFETY: only this worker owns the assigned IddCx swapchain and calls delete once.
        unsafe { rs_delete_swapchain(self.0) };
    }
}

fn create_device(luid: LUID) -> windows::core::Result<IDXGIDevice> {
    // SAFETY: these calls use typed references and D3D11 writes to the local device slot.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(luid)?;
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        device
            .ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?
            .cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{WAIT_EVENT, WAIT_FAILED};

    #[test]
    fn frame_wait_keeps_stop_priority_and_reports_unexpected_status() {
        let next_frame = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
        assert_eq!(wait_decision(WAIT_OBJECT_0, next_frame), WaitDecision::Stop);
        assert_eq!(
            wait_decision(next_frame, next_frame),
            WaitDecision::Continue
        );
        assert_eq!(
            wait_decision(WAIT_TIMEOUT, WAIT_TIMEOUT),
            WaitDecision::Continue
        );
        assert_eq!(
            wait_decision(WAIT_FAILED, next_frame),
            WaitDecision::Failed(WAIT_FAILED)
        );
        assert_eq!(
            wait_decision(WAIT_TIMEOUT, next_frame),
            WaitDecision::Failed(WAIT_TIMEOUT)
        );
    }

    #[test]
    fn description_ffi_counts_first_and_copies_only_into_a_large_enough_buffer() {
        let (mut count, mut hdr) = (9, 9);
        assert_eq!(
            rs_describe_modes(
                std::ptr::null(),
                128,
                std::ptr::null_mut(),
                0,
                &mut count,
                &mut hdr
            ),
            0
        );
        assert_eq!((count, hdr), (0, 0));
        let description =
            monitor::describe(monitor::HDR_PROFILE, Identity::Session(3), None).unwrap();
        let edid = &description.edid;
        assert_eq!(
            rs_describe_modes(
                edid.as_ptr(),
                u32::MAX,
                std::ptr::null_mut(),
                0,
                &mut count,
                &mut hdr
            ),
            0
        );
        assert_eq!(
            rs_describe_modes(
                edid.as_ptr(),
                edid.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut count,
                &mut hdr
            ),
            1
        );
        assert_eq!((count as usize, hdr), (description.modes.len(), 1));
        let mut modes = vec![description.modes[0]; count as usize - 1];
        let blank = modes.clone();
        rs_describe_modes(
            edid.as_ptr(),
            edid.len() as u32,
            modes.as_mut_ptr(),
            modes.len() as u32,
            &mut count,
            &mut hdr,
        );
        assert_eq!(modes, blank, "a short buffer is left untouched");
        modes.push(modes[0]);
        rs_describe_modes(
            edid.as_ptr(),
            edid.len() as u32,
            modes.as_mut_ptr(),
            modes.len() as u32,
            &mut count,
            &mut hdr,
        );
        assert_eq!(modes, description.modes.to_vec());
    }
}
