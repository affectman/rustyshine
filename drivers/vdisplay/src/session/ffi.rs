//! The C ABI between the WDF shim in `wdk.cpp` and the session device.

use std::ffi::c_void;

use super::{Adapter, Native, SessionDevice};
use crate::{
    leases::{self, Binding, ClientId, Status, Target},
    monitor::{Description, MonitorMode},
};

/// A monitor description as the C shim sees it. `owner` keeps the memory alive
/// and goes back to [`rs_free_description`] exactly once.
#[repr(C)]
pub(crate) struct DescriptionView {
    edid: *const u8,
    edid_size: u32,
    modes: *const MonitorMode,
    mode_count: u32,
    hdr: u32,
    owner: *mut c_void,
}

impl DescriptionView {
    /// Hand the description to C. The boxed allocation does not move, so the
    /// pointers stay valid until the owner is freed.
    pub(crate) fn transfer(description: Description) -> Self {
        let owner = Box::into_raw(Box::new(description));
        // SAFETY: the box was just created and stays allocated until rs_free_description.
        let description = unsafe { &*owner };
        Self {
            edid: description.edid.as_ptr(),
            edid_size: description.edid.len() as u32,
            modes: description.modes.as_ptr(),
            mode_count: description.modes.len() as u32,
            hdr: u32::from(description.hdr),
            owner: owner.cast(),
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rs_free_description(owner: *mut c_void) {
    if !owner.is_null() {
        // SAFETY: the C shim returns each transferred owner once, after the monitor is gone.
        drop(unsafe { Box::from_raw(owner.cast::<Description>()) });
    }
}

unsafe extern "C" {
    fn rs_publish_session_monitor(
        adapter: *mut c_void,
        connector: u32,
        lease: u64,
        client: *const u8,
        description: *const DescriptionView,
        monitor: *mut usize,
        target: *mut Target,
    ) -> Status;
    fn rs_depart_session_monitor(monitor: usize) -> Status;
    fn rs_is_file_closed(file: usize) -> i32;
    fn rs_set_render_adapter(adapter: *mut c_void, low: u32, high: i32);
}

pub(crate) struct Ffi;

impl Native for Ffi {
    fn publish(
        &self,
        adapter: usize,
        connector: u32,
        lease: u64,
        client: &ClientId,
        description: Description,
    ) -> Result<Binding, Status> {
        let view = DescriptionView::transfer(description);
        let mut binding = Binding {
            monitor: 0,
            target: Target::default(),
        };
        // SAFETY: the device is pinned and the lease table holds the only native
        // operation claim. The shim takes the description on every path and
        // copies the client GUID.
        let status = unsafe {
            rs_publish_session_monitor(
                adapter as *mut c_void,
                connector,
                lease,
                client.as_ptr(),
                &view,
                &mut binding.monitor,
                &mut binding.target,
            )
        };
        if status < 0 { Err(status) } else { Ok(binding) }
    }

    fn depart(&self, monitor: usize) -> Status {
        // SAFETY: only the current removal claim can use the arrived monitor handle.
        unsafe { rs_depart_session_monitor(monitor) }
    }

    fn file_closed(&self, file: usize) -> bool {
        // SAFETY: the WDF request owns a reference to its file object until completion.
        unsafe { rs_is_file_closed(file) != 0 }
    }

    fn set_render_adapter(&self, adapter: usize, luid: u64) {
        // SAFETY: the adapter is bound and the caller holds the native operation claim.
        unsafe { rs_set_render_adapter(adapter as *mut c_void, luid as u32, (luid >> 32) as i32) };
    }
}

type Device = SessionDevice<Ffi>;

#[unsafe(no_mangle)]
extern "C" fn rs_create_sessions() -> *mut Device {
    Box::into_raw(Box::new(SessionDevice::new(Ffi)))
}

#[unsafe(no_mangle)]
extern "C" fn rs_destroy_sessions(device: *mut Device) {
    // SAFETY: called once from EvtDestroy, after child callbacks have stopped.
    drop(unsafe { Box::from_raw(device) });
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_bind(
    device: &Device,
    adapter: usize,
    profile: u32,
    features: u32,
    generation: u64,
) {
    device.bind(
        Adapter {
            handle: adapter,
            profile,
            features,
        },
        generation,
    );
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_set_power(device: &Device, powered: i32) {
    device.set_power(powered != 0);
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_tick(device: &Device) {
    device.sweep();
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_file_closed(device: &Device, file: usize) {
    device.file_closed(file);
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_monitor_gone(device: &Device, lease: u64) {
    device.monitor_gone(lease);
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_forget_adapter(device: &Device, generation: u64) {
    device.forget_adapter(generation);
}

#[unsafe(no_mangle)]
extern "C" fn rs_sessions_control(
    device: &Device,
    file: usize,
    code: u32,
    data: *const u8,
    input_size: usize,
    output: *mut u8,
    output_size: usize,
    written: &mut usize,
) -> Status {
    *written = 0;
    if data.is_null() || input_size > leases::MAX_INPUT_SIZE {
        return leases::INVALID_PARAMETER;
    }
    // SAFETY: the C shim supplies a private stack copy of the request input.
    let bytes = unsafe { std::slice::from_raw_parts(data, input_size) };
    let output_size = if output.is_null() { 0 } else { output_size };
    let command = match leases::parse(code, bytes, output_size) {
        Ok(command) => command,
        Err(status) => return status,
    };
    match device.control(file, command) {
        Ok(reply) => {
            if output_size != 0 {
                // SAFETY: WDF retrieved a writable response of output_size bytes,
                // and parse checked it holds this reply.
                let output = unsafe { std::slice::from_raw_parts_mut(output, output_size) };
                *written = reply.write(output);
            }
            0
        }
        Err(status) => status,
    }
}
