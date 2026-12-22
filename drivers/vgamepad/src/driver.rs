//! The Rust side of `wdk.cpp`: VHF through `vhf.h` and the C entry points
//! the WDF glue calls.

use crate::pads::{self, Pad, Pads, STATUS_NOT_SUPPORTED, STATUS_SUCCESS, Spec};
use rustyshine_gamepad_wire::{self as wire, Profile};
use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
        TIMER_ALL_ACCESS, WaitForSingleObject,
    },
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct HidXferPacket {
    report_buffer: *mut u8,
    report_buffer_len: u32,
    report_id: u8,
}

type ReadyCallback = unsafe extern "C" fn(*mut c_void);
type OperationCallback =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut HidXferPacket);

/// `VHF_CONFIG` for user mode, field for field.
#[repr(C)]
struct VhfConfig {
    size: u32,
    client_context: *mut c_void,
    operation_context_size: u32,
    file_handle: *mut c_void,
    vendor_id: u16,
    product_id: u16,
    version_number: u16,
    container_id: Guid,
    instance_id_length: u16,
    instance_id: *mut u16,
    report_descriptor_length: u16,
    report_descriptor: *mut u8,
    ready_for_next_read_report: Option<ReadyCallback>,
    get_feature: Option<OperationCallback>,
    set_feature: Option<OperationCallback>,
    write_report: Option<OperationCallback>,
    get_input_report: Option<OperationCallback>,
    cleanup: Option<ReadyCallback>,
    hardware_ids_length: u16,
    hardware_ids: *mut u16,
}

unsafe extern "C" {
    fn VhfCreate(config: *mut VhfConfig, handle: *mut *mut c_void) -> i32;
    fn VhfStart(handle: *mut c_void) -> i32;
    fn VhfDelete(handle: *mut c_void, wait: u8);
    fn VhfReadReportSubmit(handle: *mut c_void, packet: *mut HidXferPacket) -> i32;
    fn VhfAsyncOperationComplete(operation: *mut c_void, status: i32) -> i32;
    fn rs_feedback_ready(device: *mut c_void, file: usize);
    fn rs_trace(message: *const u16, failure: i32);
    fn rs_vhf_config_size() -> usize;
}

fn trace(message: &str, failure: bool) {
    let wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
    // SAFETY: a null-terminated wide string that outlives the call.
    unsafe { rs_trace(wide.as_ptr(), i32::from(failure)) };
}

/// Pads' names in the device tree: profile and address, the same on every plug.
const CONTAINER: Guid = Guid {
    data1: 0xbd34_7af0,
    data2: 0x1b35,
    data3: 0x4b9e,
    data4: [0x9d, 0x99, 0x7b, 0x40, 0xc8, 0x89, 0x73, 0x61],
};

struct Identity {
    instance: Vec<u16>,
    hardware_ids: Vec<u16>,
}

struct Vhf {
    /// The VHF file handle, set when the device starts.
    file: AtomicUsize,
    /// Strings VHF was given, kept until the device goes.
    identities: Mutex<HashMap<usize, Identity>>,
}

impl pads::Vhf for Arc<Vhf> {
    fn create(&self, pad: &Spec, context: *const c_void) -> Result<usize, i32> {
        let tag = match pad.profile {
            Profile::Xbox => "Xbox",
            Profile::Ds4 => "DS4",
            Profile::DualSense => "DualSense",
        };
        let address: String = pad.address.iter().map(|b| format!("{b:02X}")).collect();
        let mut identity = Identity {
            instance: format!("{tag}_{address}")
                .encode_utf16()
                .chain([0])
                .collect(),
            hardware_ids: if pad.hardware_ids.is_empty() {
                Vec::new()
            } else {
                pads::multi_sz(&pad.hardware_ids)
            },
        };
        let mut container = CONTAINER;
        container.data4[0] = pad.profile as u8;
        container.data4[2..].copy_from_slice(&pad.address);
        let descriptor = pad.profile.descriptor();
        let (vendor, product, version) = pad.profile.identity();
        let features = pad.profile != Profile::Xbox;
        let mut config = VhfConfig {
            size: size_of::<VhfConfig>() as u32,
            client_context: context.cast_mut(),
            operation_context_size: 0,
            file_handle: self.file.load(Ordering::Acquire) as *mut c_void,
            vendor_id: vendor,
            product_id: product,
            version_number: version,
            container_id: container,
            instance_id_length: (identity.instance.len() * 2) as u16,
            instance_id: identity.instance.as_mut_ptr(),
            report_descriptor_length: descriptor.len() as u16,
            report_descriptor: descriptor.as_ptr().cast_mut(),
            ready_for_next_read_report: Some(ready),
            get_feature: features.then_some(get_feature as OperationCallback),
            set_feature: features.then_some(set_feature as OperationCallback),
            write_report: Some(write_report),
            get_input_report: Some(get_input_report),
            cleanup: None,
            hardware_ids_length: (identity.hardware_ids.len() * 2) as u16,
            hardware_ids: if identity.hardware_ids.is_empty() {
                std::ptr::null_mut()
            } else {
                identity.hardware_ids.as_mut_ptr()
            },
        };
        let mut handle = std::ptr::null_mut();
        // SAFETY: the config points at buffers that live in `identity` or are static.
        let status = unsafe { VhfCreate(&mut config, &mut handle) };
        if status < 0 {
            trace(&format!("VhfCreate {tag}: 0x{status:08x}"), true);
            return Err(status);
        }
        lock(&self.identities).insert(handle as usize, identity);
        Ok(handle as usize)
    }

    fn start(&self, handle: usize) -> i32 {
        // SAFETY: a handle from VhfCreate that has not been deleted.
        let status = unsafe { VhfStart(handle as *mut c_void) };
        if status < 0 {
            trace(&format!("VhfStart: 0x{status:08x}"), true);
        }
        status
    }

    fn submit(&self, handle: usize, report: &[u8]) -> i32 {
        let mut packet = HidXferPacket {
            report_buffer: report.as_ptr().cast_mut(),
            report_buffer_len: report.len() as u32,
            report_id: report[0],
        };
        // SAFETY: VHF copies the report before returning when it is not buffering.
        unsafe { VhfReadReportSubmit(handle as *mut c_void, &mut packet) }
    }

    fn delete(&self, handle: usize) {
        // SAFETY: the pads delete each handle once; TRUE waits out every callback.
        unsafe { VhfDelete(handle as *mut c_void, 1) };
        lock(&self.identities).remove(&handle);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// # Safety
/// `context` is the pad pointer `Pads` gave `VhfCreate`; it lives until `VhfDelete` returns.
unsafe fn pad<'a>(context: *mut c_void) -> &'a Pad {
    unsafe { &*context.cast::<Pad>() }
}

/// # Safety
/// VHF passes a packet with a buffer of `report_buffer_len` bytes.
unsafe fn buffer<'a>(packet: *mut HidXferPacket) -> (&'a mut HidXferPacket, &'a mut [u8]) {
    let packet = unsafe { &mut *packet };
    let bytes = if packet.report_buffer.is_null() {
        &mut []
    } else {
        unsafe {
            std::slice::from_raw_parts_mut(packet.report_buffer, packet.report_buffer_len as usize)
        }
    };
    (packet, bytes)
}

fn complete(operation: *mut c_void, status: i32) {
    // SAFETY: each operation handle is completed exactly once.
    unsafe { VhfAsyncOperationComplete(operation, status) };
}

unsafe extern "C" fn ready(context: *mut c_void) {
    unsafe { pad(context) }.ready();
}

unsafe extern "C" fn write_report(
    context: *mut c_void,
    operation: *mut c_void,
    _: *mut c_void,
    packet: *mut HidXferPacket,
) {
    let (packet, bytes) = unsafe { buffer(packet) };
    // The HID class leaves the report ID in front; keep one either way.
    let report = if bytes.first() == Some(&packet.report_id) {
        bytes.to_vec()
    } else {
        [&[packet.report_id][..], bytes].concat()
    };
    unsafe { pad(context) }.output(&report);
    complete(operation, STATUS_SUCCESS);
}

unsafe extern "C" fn get_feature(
    context: *mut c_void,
    operation: *mut c_void,
    _: *mut c_void,
    packet: *mut HidXferPacket,
) {
    let (packet, bytes) = unsafe { buffer(packet) };
    let status = match unsafe { pad(context) }.feature(packet.report_id) {
        Some(report) if report.len() <= bytes.len() => {
            bytes[..report.len()].copy_from_slice(&report);
            packet.report_buffer_len = report.len() as u32;
            STATUS_SUCCESS
        }
        _ => STATUS_NOT_SUPPORTED,
    };
    complete(operation, status);
}

unsafe extern "C" fn set_feature(
    _: *mut c_void,
    operation: *mut c_void,
    _: *mut c_void,
    _: *mut HidXferPacket,
) {
    // Pairing and calibration writes change nothing on a virtual pad.
    complete(operation, STATUS_SUCCESS);
}

unsafe extern "C" fn get_input_report(
    context: *mut c_void,
    operation: *mut c_void,
    _: *mut c_void,
    packet: *mut HidXferPacket,
) {
    let (packet, bytes) = unsafe { buffer(packet) };
    let latest = unsafe { pad(context) }.latest();
    let status = if latest.len() <= bytes.len() {
        bytes[..latest.len()].copy_from_slice(&latest);
        packet.report_buffer_len = latest.len() as u32;
        STATUS_SUCCESS
    } else {
        STATUS_NOT_SUPPORTED
    };
    complete(operation, status);
}

struct Driver {
    pads: Arc<Pads>,
    vhf: Arc<Vhf>,
    ticker: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>>,
}

impl Driver {
    fn start_ticker(&self) {
        let mut ticker = lock(&self.ticker);
        if ticker.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (pads, done) = (self.pads.clone(), stop.clone());
        let worker = thread::Builder::new()
            .name("pad-clock".into())
            .spawn(move || tick(&pads, &done));
        match worker {
            Ok(worker) => *ticker = Some((stop, worker)),
            Err(error) => trace(&format!("Pad clock: {error}"), true),
        }
    }

    fn stop_ticker(&self) {
        if let Some((stop, worker)) = lock(&self.ticker).take() {
            stop.store(true, Ordering::Release);
            let _ = worker.join();
        }
    }
}

/// Wake when the next PlayStation report is due; every 50 ms while none is
/// plugged, so a new pad starts its stream promptly.
fn tick(pads: &Pads, stop: &AtomicBool) {
    // SAFETY: plain kernel object calls; the handle is closed below.
    let timer = unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
    };
    let Ok(timer) = timer else {
        trace("Pad clock: no high-resolution timer", true);
        return;
    };
    let mut wait = Duration::from_millis(500);
    while !stop.load(Ordering::Acquire) {
        // Relative due time in 100 ns units.
        let due = -(wait.as_micros().max(100) as i64 * 10);
        // SAFETY: a valid timer handle.
        unsafe {
            if SetWaitableTimer(timer, &due, 0, None, None, false).is_err() {
                break;
            }
            WaitForSingleObject(timer, INFINITE);
        }
        wait = pads
            .tick()
            .unwrap_or(Duration::from_millis(50))
            .min(Duration::from_millis(50));
    }
    // SAFETY: the timer handle created above.
    let _ = unsafe { CloseHandle(timer) };
}

#[unsafe(no_mangle)]
extern "C" fn rs_pads_create(device: *mut c_void) -> *mut c_void {
    let vhf = Arc::new(Vhf {
        file: AtomicUsize::new(0),
        identities: Mutex::new(HashMap::new()),
    });
    let device = device as usize;
    let wake = move |file| {
        // SAFETY: the WDF device context outlives its pads; the C side serialises queue access.
        unsafe { rs_feedback_ready(device as *mut c_void, file) }
    };
    let version = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .chain([0])
        .collect::<Vec<u16>>();
    let driver = Driver {
        pads: Arc::new(Pads::new(
            Box::new(vhf.clone()),
            Box::new(wake),
            [version[0], version[1], version[2], version[3]],
        )),
        vhf,
        ticker: Mutex::new(None),
    };
    Box::into_raw(Box::new(driver)).cast()
}

/// # Safety
/// `driver` comes from `rs_pads_create` and is not used afterwards.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_destroy(driver: *mut c_void) {
    let driver = unsafe { Box::from_raw(driver.cast::<Driver>()) };
    driver.pads.detach();
    driver.stop_ticker();
}

/// # Safety
/// `driver` comes from `rs_pads_create`; `ids` holds `chars` wide characters when non-null.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_attach(
    driver: *mut c_void,
    file: HANDLE,
    ids: *const u16,
    chars: u32,
) {
    let driver = unsafe { &*driver.cast::<Driver>() };
    // SAFETY: both sides compile `VHF_CONFIG` from the same SDK header.
    let expected = unsafe { rs_vhf_config_size() };
    if expected != size_of::<VhfConfig>() {
        trace(
            &format!(
                "VHF_CONFIG is {expected} bytes, Rust has {}",
                size_of::<VhfConfig>()
            ),
            true,
        );
        return;
    }
    let lab = (!ids.is_null() && chars > 0).then(|| {
        let wide = unsafe { std::slice::from_raw_parts(ids, chars as usize) };
        wide.split(|&c| c == 0)
            .filter(|id| !id.is_empty())
            .map(String::from_utf16_lossy)
            .collect::<Vec<_>>()
    });
    driver.vhf.file.store(file.0 as usize, Ordering::Release);
    driver.pads.attach(lab.filter(|ids| !ids.is_empty()));
    driver.start_ticker();
}

/// # Safety
/// `driver` comes from `rs_pads_create`.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_detach(driver: *mut c_void) {
    let driver = unsafe { &*driver.cast::<Driver>() };
    driver.pads.detach();
    driver.stop_ticker();
    driver.vhf.file.store(0, Ordering::Release);
}

/// # Safety
/// `driver` comes from `rs_pads_create`.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_file_closed(driver: *mut c_void, file: usize) {
    unsafe { &*driver.cast::<Driver>() }.pads.file_closed(file);
}

/// # Safety
/// `driver` comes from `rs_pads_create`; the buffers hold the given sizes.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_control(
    driver: *mut c_void,
    file: usize,
    code: u32,
    input: *const u8,
    input_size: usize,
    output: *mut u8,
    output_size: usize,
    written: &mut usize,
) -> i32 {
    *written = 0;
    let driver = unsafe { &*driver.cast::<Driver>() };
    let input = unsafe { std::slice::from_raw_parts(input, input_size) };
    let output = if output.is_null() {
        &mut []
    } else {
        unsafe { std::slice::from_raw_parts_mut(output, output_size) }
    };
    match driver.pads.control(file, code, input, output) {
        Ok(count) => {
            *written = count;
            STATUS_SUCCESS
        }
        Err(status) => status.0,
    }
}

/// # Safety
/// `driver` comes from `rs_pads_create`; `output` holds `output_size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn rs_pads_take_feedback(
    driver: *mut c_void,
    file: usize,
    output: *mut u8,
    output_size: usize,
) -> u32 {
    let driver = unsafe { &*driver.cast::<Driver>() };
    if output_size < wire::FEEDBACK_LEN {
        return 0;
    }
    let Some(feedback) = driver.pads.take_feedback(file) else {
        return 0;
    };
    let output = unsafe { std::slice::from_raw_parts_mut(output, wire::FEEDBACK_LEN) };
    output.copy_from_slice(&feedback.encode());
    1
}
