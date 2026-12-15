use rustyshine_protocol::seam::{InputEvent, MAX_TOUCH_CONTACTS, PointerAction, PointerSample};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{ERROR_NOT_READY, POINT, RECT},
    UI::{
        Controls::{
            CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
            POINTER_FEEDBACK_NONE, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::Pointer::*,
        WindowsAndMessaging::*,
    },
};

/// A synthetic pen or touch device of this process.
///
/// Windows keeps one `RawInputManager` handle in the process for every synthetic pointer
/// device it ever created: `DestroySyntheticPointerDevice` does not give it back, and neither
/// does the exit of the thread that created the device (measured 2026-12-14 on Windows 11
/// builds 26100 and 26300). The console worker opened a pen and a touch device for every
/// stream to answer whether the host can inject them, and grew by two handles a stream.
/// So a device that is no longer needed waits in [`SPARES`] for the next user instead of
/// being destroyed, and the process holds no more devices of a kind than it ever used at
/// once: one for a stream, two while a stream takes over the session of another. Only a
/// device that failed is destroyed, since its state in Windows is unknown.
///
/// A device is an object of the process, not of the thread that created it: in the lab guest
/// a pen and a touch device created on a thread that had exited took hover, down and up
/// frames from two other threads, and a new contact after one left down.
struct Device {
    handle: HSYNTHETICPOINTERDEVICE,
    kind: POINTER_INPUT_TYPE,
}

/// A device handle on its way between threads.
struct Spare(HSYNTHETICPOINTERDEVICE);

// SAFETY: A synthetic pointer device belongs to the process and works from any of its threads
// (see `Device`); the handle is used by one owner at a time, which `SPARES` hands it to.
unsafe impl Send for Spare {}

/// The devices no one uses now.
static SPARES: Mutex<Spares<Spare>> = Mutex::new(Spares::new());

/// The idle items of each kind of pointer, all of them: destroying a device would not give
/// its handle back (see `Device`).
struct Spares<T> {
    pen: Vec<T>,
    touch: Vec<T>,
}

impl<T> Spares<T> {
    const fn new() -> Self {
        Self {
            pen: Vec::new(),
            touch: Vec::new(),
        }
    }

    fn kind(&mut self, kind: POINTER_INPUT_TYPE) -> &mut Vec<T> {
        if kind == PT_PEN {
            &mut self.pen
        } else {
            &mut self.touch
        }
    }

    fn take(&mut self, kind: POINTER_INPUT_TYPE) -> Option<T> {
        self.kind(kind).pop()
    }

    /// Keeps `item` for the next user of its kind.
    fn give(&mut self, kind: POINTER_INPUT_TYPE, item: T) {
        self.kind(kind).push(item);
    }
}

impl Device {
    /// The idle device of this kind, or a new one. A pen has one contact, a touch device
    /// `MAX_TOUCH_CONTACTS`, so the kind decides the device.
    fn open(kind: POINTER_INPUT_TYPE) -> windows::core::Result<Self> {
        let spare = SPARES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take(kind);
        if let Some(Spare(handle)) = spare {
            return Ok(Self { handle, kind });
        }
        let count = if kind == PT_PEN {
            1
        } else {
            MAX_TOUCH_CONTACTS as u32
        };
        // SAFETY: The arguments describe one pen or a fixed maximum of touch contacts.
        let handle = unsafe { CreateSyntheticPointerDevice(kind, count, POINTER_FEEDBACK_NONE)? };
        Ok(Self { handle, kind })
    }

    /// Destroys a device whose injection failed instead of keeping it for the next user.
    fn discard(self) {
        let handle = self.handle;
        std::mem::forget(self);
        // SAFETY: The handle came from CreateSyntheticPointerDevice and had this single owner,
        // which is gone without its Drop.
        unsafe { DestroySyntheticPointerDevice(handle) };
    }

    fn send(&self, frame: &[POINTER_TYPE_INFO]) -> windows::core::Result<()> {
        // SAFETY: This live device belongs to the process and has this single owner. The
        // selected union member in each initialized record matches the device type. The call
        // consumes the slice synchronously.
        let result = unsafe { InjectSyntheticPointerInput(self.handle, frame) };
        if result
            .as_ref()
            .is_err_and(|error| error.code() == ERROR_NOT_READY.to_hresult())
        {
            // Windows can briefly reject timestamps less than 0.1 ms apart. Retry the same frame once.
            let until = Instant::now() + Duration::from_micros(150);
            while Instant::now() < until {
                std::hint::spin_loop();
            }
            // SAFETY: The previously attempted frame and live device are unchanged.
            return unsafe { InjectSyntheticPointerInput(self.handle, frame) };
        }
        result
    }
}

impl Drop for Device {
    /// Back to the spares for the next user.
    fn drop(&mut self) {
        SPARES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .give(self.kind, Spare(self.handle));
    }
}

pub(in crate::platform::windows) fn supported() -> bool {
    if super::check_session().is_err() {
        return false;
    }
    static SUPPORT: crate::platform::Cached<bool> =
        crate::platform::Cached::new(Duration::from_secs(3));
    // The devices go back to the spares, so the next check and the next stream reuse them.
    SUPPORT.get(|| Device::open(PT_PEN).is_ok() && Device::open(PT_TOUCH).is_ok())
}

#[derive(Clone, Copy, PartialEq)]
struct Viewport {
    display: RECT,
    origin: POINT,
}

impl Viewport {
    fn current(display: RECT) -> Self {
        // SAFETY: These selectors query the current virtual screen origin without mutating it.
        let origin = unsafe {
            POINT {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            }
        };
        Self { display, origin }
    }

    fn bounds(self) -> RECT {
        RECT {
            left: self.display.left - self.origin.x,
            right: self.display.right - self.origin.x,
            top: self.display.top - self.origin.y,
            bottom: self.display.bottom - self.origin.y,
        }
    }

    fn pixel(self, sample: PointerSample) -> POINT {
        let view = self.bounds();
        let map = |start: i32, end: i32, pos: f32| {
            start + (pos.clamp(0.0, 1.0) * (end - start - 1).max(0) as f32).round() as i32
        };
        POINT {
            x: map(view.left, view.right, sample.x),
            y: map(view.top, view.bottom, sample.y),
        }
    }
}

fn next_flags(
    action: PointerAction,
    previous: Option<POINTER_FLAGS>,
    pen: bool,
) -> Option<POINTER_FLAGS> {
    use PointerAction::*;
    let range = POINTER_FLAG_INRANGE;
    let contact = range | POINTER_FLAG_INCONTACT;
    let touching = previous.is_some_and(|flags| flags.contains(POINTER_FLAG_INCONTACT));
    Some(match action {
        Hover if !touching => range | POINTER_FLAG_UPDATE,
        Down => {
            contact
                | if touching {
                    POINTER_FLAG_UPDATE
                } else {
                    POINTER_FLAG_DOWN
                }
        }
        Move if touching => contact | POINTER_FLAG_UPDATE,
        Up if touching => POINTER_FLAG_UP | if pen { range } else { POINTER_FLAG_NONE },
        Buttons if pen => (previous? & contact) | POINTER_FLAG_UPDATE,
        Cancel | CancelAll | Leave if previous.is_some() => {
            if touching {
                POINTER_FLAG_UP | POINTER_FLAG_CANCELED
            } else if action == Leave {
                POINTER_FLAG_UPDATE
            } else {
                POINTER_FLAG_UPDATE | POINTER_FLAG_CANCELED
            }
        }
        _ => return None,
    })
}

fn pointer_info(
    kind: POINTER_INPUT_TYPE,
    id: u32,
    info: Option<POINTER_INFO>,
    viewport: Viewport,
    sample: PointerSample,
    action: PointerAction,
) -> Option<POINTER_INFO> {
    let flags = next_flags(action, info.map(|info| info.pointerFlags), kind == PT_PEN)?;
    let point = if matches!(
        action,
        PointerAction::Down | PointerAction::Move | PointerAction::Hover
    ) {
        viewport.pixel(sample)
    } else {
        // Up, cancellation, leave and button-only preserve the previous accepted position.
        info?.ptPixelLocation
    };
    Some(POINTER_INFO {
        pointerType: kind,
        pointerId: id,
        pointerFlags: flags,
        ptPixelLocation: point,
        ..Default::default()
    })
}

fn refresh(info: &mut POINTER_INFO) {
    info.pointerFlags =
        (info.pointerFlags & (POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT)) | POINTER_FLAG_UPDATE;
}

fn pen_record(
    previous: Option<POINTER_PEN_INFO>,
    viewport: Viewport,
    action: PointerAction,
    tool: u8,
    buttons: u8,
    tilt: Option<u8>,
    sample: PointerSample,
) -> Option<POINTER_PEN_INFO> {
    let info = pointer_info(
        PT_PEN,
        0,
        previous.map(|info| info.pointerInfo),
        viewport,
        sample,
        action,
    )?;
    let touching = info.pointerFlags.contains(POINTER_FLAG_INCONTACT);
    let mut data = POINTER_PEN_INFO {
        pointerInfo: info,
        ..previous.unwrap_or_default()
    };
    if matches!(
        action,
        PointerAction::Cancel | PointerAction::CancelAll | PointerAction::Leave
    ) {
        data.penMask = PEN_MASK_NONE;
        data.penFlags = PEN_FLAG_NONE;
        return Some(data);
    }
    data.penFlags &= !PEN_FLAG_BARREL;
    if buttons != 0 {
        // Windows exposes one native barrel button for a pen.
        data.penFlags |= PEN_FLAG_BARREL;
    }
    if tool != 0 {
        data.penFlags &= !(PEN_FLAG_INVERTED | PEN_FLAG_ERASER);
        if tool == 2 {
            data.penFlags |= PEN_FLAG_INVERTED;
            if touching {
                data.penFlags |= PEN_FLAG_ERASER;
            }
        }
    }
    if action == PointerAction::Buttons {
        return Some(data);
    }
    data.penMask = PEN_MASK_NONE;
    if touching {
        data.pressure = (sample.pressure * 1024.0).round() as u32;
        data.penMask |= PEN_MASK_PRESSURE;
    }
    if let Some(rotation) = sample.rotation {
        data.rotation = u32::from(rotation);
        data.penMask |= PEN_MASK_ROTATION;
        if let Some(tilt) = tilt {
            let (sin, cos) = f32::from(tilt).to_radians().sin_cos();
            let (x, y) = (-f32::from(rotation)).to_radians().sin_cos();
            data.tiltX = (x * sin).atan2(cos).to_degrees().round() as i32;
            data.tiltY = (y * sin).atan2(cos).to_degrees().round() as i32;
            data.penMask |= PEN_MASK_TILT_X | PEN_MASK_TILT_Y;
        }
    }
    Some(data)
}

type Touches = [Option<(u32, POINTER_TOUCH_INFO)>; MAX_TOUCH_CONTACTS];

fn touch_record(
    previous: Option<POINTER_TOUCH_INFO>,
    viewport: Viewport,
    action: PointerAction,
    id: u32,
    sample: PointerSample,
) -> Option<POINTER_TOUCH_INFO> {
    let info = pointer_info(
        PT_TOUCH,
        id,
        previous.map(|info| info.pointerInfo),
        viewport,
        sample,
        action,
    )?;
    let mut data = POINTER_TOUCH_INFO {
        pointerInfo: info,
        ..Default::default()
    };
    if info.pointerFlags.contains(POINTER_FLAG_INCONTACT) {
        if sample.pressure > 0.0 {
            data.pressure = (sample.pressure * 1024.0).round() as u32;
            data.touchMask |= TOUCH_MASK_PRESSURE;
        }
        if sample.major > 0.0 && sample.minor > 0.0 {
            let r = viewport.bounds();
            let (sin, cos) = f32::from(sample.rotation.unwrap_or(45))
                .to_radians()
                .sin_cos();
            let rx =
                ((sample.major * cos).hypot(sample.minor * sin) * (r.right - r.left) as f32 * 0.5)
                    .ceil() as i32;
            let ry =
                ((sample.major * sin).hypot(sample.minor * cos) * (r.bottom - r.top) as f32 * 0.5)
                    .ceil() as i32;
            let POINT { x, y } = info.ptPixelLocation;
            data.rcContact = RECT {
                left: (x - rx).max(r.left),
                right: (x + rx).min(r.right),
                top: (y - ry).max(r.top),
                bottom: (y + ry).min(r.bottom),
            };
            data.touchMask |= TOUCH_MASK_CONTACTAREA;
        }
    }
    if let Some(rotation) = sample.rotation {
        data.orientation = u32::from(rotation);
        data.touchMask |= TOUCH_MASK_ORIENTATION;
    }
    Some(data)
}

fn touch_frame(
    current: Touches,
    viewport: Viewport,
    action: PointerAction,
    pointer: u32,
    sample: PointerSample,
) -> Option<Touches> {
    let mut frame = current;
    if action == PointerAction::CancelAll {
        for (i, entry) in frame.iter_mut().enumerate() {
            if let Some((_, info)) = entry {
                *info = touch_record(Some(*info), viewport, action, i as u32, sample)?;
            }
        }
        return Some(frame);
    }
    let index = current
        .iter()
        .position(|entry| entry.is_some_and(|(id, _)| id == pointer))
        .or_else(|| {
            matches!(action, PointerAction::Down | PointerAction::Hover)
                .then(|| current.iter().position(Option::is_none))
                .flatten()
        })?;
    for (_, info) in frame.iter_mut().flatten() {
        refresh(&mut info.pointerInfo);
    }
    let info = touch_record(
        current[index].map(|(_, info)| info),
        viewport,
        action,
        index as u32,
        sample,
    )?;
    frame[index] = Some((pointer, info));
    Some(frame)
}

#[derive(Default)]
pub(in crate::platform::windows) struct PointerInput {
    viewport: Option<Viewport>,
    pen_device: Option<Device>,
    touch_device: Option<Device>,
    pen: Option<POINTER_PEN_INFO>,
    touches: Touches,
}

impl PointerInput {
    pub(in crate::platform::windows) fn active(&self) -> bool {
        self.pen.is_some() || self.touches.iter().any(Option::is_some)
    }

    pub(in crate::platform::windows) fn send(&mut self, event: InputEvent, display: RECT) -> bool {
        let viewport = Viewport::current(display);
        if self.viewport != Some(viewport) {
            // A display reset cancels the old contacts in Windows. Recreate devices on new contacts.
            *self = Self {
                viewport: Some(viewport),
                ..Self::default()
            };
        }
        match event {
            InputEvent::Pen {
                action,
                tool,
                buttons,
                tilt,
                sample,
            } => pen_record(self.pen, viewport, action, tool, buttons, tilt, sample)
                .is_none_or(|frame| self.send_pen(frame)),
            InputEvent::Touch {
                action,
                pointer,
                sample,
            } => touch_frame(self.touches, viewport, action, pointer, sample)
                .is_none_or(|frame| self.send_touches(frame)),
            InputEvent::RefreshPointers => self.refresh(),
            _ => false,
        }
    }

    fn send_pen(&mut self, info: POINTER_PEN_INFO) -> bool {
        let frame = [POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 { penInfo: info },
        }];
        let result = send(&mut self.pen_device, PT_PEN, &frame);
        self.pen = (result && info.pointerInfo.pointerFlags.contains(POINTER_FLAG_INRANGE))
            .then_some(info);
        result
    }

    fn send_touches(&mut self, contacts: Touches) -> bool {
        let mut frame = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
        let mut count = 0;
        for (_, info) in contacts.iter().flatten() {
            frame[count] = POINTER_TYPE_INFO {
                r#type: PT_TOUCH,
                Anonymous: POINTER_TYPE_INFO_0 { touchInfo: *info },
            };
            count += 1;
        }
        if count == 0 {
            return true;
        }
        let result = send(&mut self.touch_device, PT_TOUCH, &frame[..count]);
        self.touches = if result {
            contacts.map(|contact| {
                contact.filter(|(_, info)| {
                    info.pointerInfo.pointerFlags.contains(POINTER_FLAG_INRANGE)
                })
            })
        } else {
            Touches::default()
        };
        result
    }

    fn refresh(&mut self) -> bool {
        let pen = self.pen.is_none_or(|mut info| {
            refresh(&mut info.pointerInfo);
            self.send_pen(info)
        });
        let mut touches = self.touches;
        for (_, info) in touches.iter_mut().flatten() {
            refresh(&mut info.pointerInfo);
        }
        self.send_touches(touches) && pen
    }

    pub(in crate::platform::windows) fn cancel_all(&mut self) {
        if let Some(viewport) = self.viewport {
            let action = PointerAction::CancelAll;
            let sample = PointerSample::default();
            if let Some(frame) = pen_record(self.pen, viewport, action, 0, 0, None, sample) {
                self.send_pen(frame);
            }
            if let Some(frame) = touch_frame(self.touches, viewport, action, 0, sample) {
                self.send_touches(frame);
            }
        }
    }
}

fn send(
    device: &mut Option<Device>,
    kind: POINTER_INPUT_TYPE,
    frame: &[POINTER_TYPE_INFO],
) -> bool {
    let outcome = (|| {
        if device.is_none() {
            *device = Some(Device::open(kind)?);
        }
        device.as_ref().unwrap().send(frame)
    })();
    if let Err(error) = outcome {
        // Close the potentially invalidated handle so a later down starts from clean OS state.
        tracing::debug!(?kind, %error, "Synthetic pointer injection failed");
        if let Some(failed) = device.take() {
            failed.discard();
        }
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND_MONITOR: Viewport = Viewport {
        display: RECT {
            left: -1920,
            right: 0,
            top: 0,
            bottom: 1080,
        },
        origin: POINT { x: -2560, y: -200 },
    };
    const SAMPLE: PointerSample = PointerSample {
        x: 0.25,
        y: 0.5,
        pressure: 0.75,
        major: 0.05,
        minor: 0.02,
        rotation: Some(270),
    };

    #[test]
    fn eraser_pressure_and_tilt_follow_pen_transition_and_clear_on_cancel() {
        let down = pen_record(
            None,
            SECOND_MONITOR,
            PointerAction::Down,
            2,
            3,
            Some(45),
            SAMPLE,
        )
        .unwrap();
        assert_eq!(down.pointerInfo.ptPixelLocation, POINT { x: 1120, y: 740 });
        assert!(
            down.pointerInfo
                .pointerFlags
                .contains(POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN)
        );
        assert_eq!(down.pressure, 768);
        assert_eq!((down.tiltX, down.tiltY), (45, 0));
        assert_eq!(
            down.penFlags,
            PEN_FLAG_INVERTED | PEN_FLAG_ERASER | PEN_FLAG_BARREL
        );
        let buttons = pen_record(
            Some(down),
            SECOND_MONITOR,
            PointerAction::Buttons,
            2,
            0,
            None,
            PointerSample::default(),
        )
        .unwrap();
        assert_eq!(buttons.pressure, down.pressure);
        assert_eq!(buttons.penFlags, PEN_FLAG_INVERTED | PEN_FLAG_ERASER);
        let cancel = pen_record(
            Some(buttons),
            SECOND_MONITOR,
            PointerAction::CancelAll,
            0,
            0,
            None,
            PointerSample::default(),
        )
        .unwrap();
        assert_eq!(
            cancel.pointerInfo.pointerFlags,
            POINTER_FLAG_CANCELED | POINTER_FLAG_UP
        );
        assert_eq!(
            cancel.pointerInfo.ptPixelLocation,
            down.pointerInfo.ptPixelLocation
        );
        assert!(
            pen_record(
                None,
                SECOND_MONITOR,
                PointerAction::Move,
                1,
                0,
                None,
                SAMPLE
            )
            .is_none()
        );
    }

    #[test]
    fn touch_frames_update_other_active_fingers_and_keep_the_last_position_on_release() {
        let first = touch_frame(
            Touches::default(),
            SECOND_MONITOR,
            PointerAction::Down,
            900,
            SAMPLE,
        )
        .unwrap();
        let moved = PointerSample { x: 0.75, ..SAMPLE };
        let both =
            touch_frame(first, SECOND_MONITOR, PointerAction::Down, u32::MAX, moved).unwrap();
        let [(id, first), (other, second)] = both.into_iter().flatten().collect::<Vec<_>>()[..]
        else {
            panic!("expected two contacts");
        };
        assert_eq!((id, other), (900, u32::MAX));
        assert_eq!(
            (first.pointerInfo.pointerId, second.pointerInfo.pointerId),
            (0, 1)
        );
        assert!(first.pointerInfo.pointerFlags.contains(POINTER_FLAG_UPDATE));
        assert!(second.pointerInfo.pointerFlags.contains(POINTER_FLAG_DOWN));
        let up = touch_frame(both, SECOND_MONITOR, PointerAction::Up, 900, moved).unwrap();
        let released = up[0].unwrap().1;
        assert_eq!(released.pointerInfo.pointerFlags, POINTER_FLAG_UP);
        assert_eq!(
            released.pointerInfo.ptPixelLocation,
            first.pointerInfo.ptPixelLocation
        );
        assert!(touch_frame(both, SECOND_MONITOR, PointerAction::Move, 2, SAMPLE).is_none());
    }

    #[test]
    fn touch_overflow_ignores_extra_down_without_evicting_existing_contacts() {
        let mut contacts = Touches::default();
        for id in 0..MAX_TOUCH_CONTACTS as u32 {
            contacts =
                touch_frame(contacts, SECOND_MONITOR, PointerAction::Down, id, SAMPLE).unwrap();
        }
        assert!(
            touch_frame(
                contacts,
                SECOND_MONITOR,
                PointerAction::Down,
                u32::MAX,
                SAMPLE
            )
            .is_none()
        );
        let cancelled = touch_frame(
            contacts,
            SECOND_MONITOR,
            PointerAction::CancelAll,
            0,
            SAMPLE,
        )
        .unwrap();
        for (_, contact) in cancelled.into_iter().flatten() {
            assert_eq!(
                contact.pointerInfo.pointerFlags,
                POINTER_FLAG_UP | POINTER_FLAG_CANCELED
            );
        }
    }

    #[test]
    fn every_spare_waits_for_the_next_user_of_its_kind() {
        let mut spares = Spares::new();
        spares.give(PT_PEN, 1);
        spares.give(PT_TOUCH, 2);
        // The pen of a stream that took over another one's session waits too.
        spares.give(PT_PEN, 3);
        assert_eq!(spares.take(PT_TOUCH), Some(2));
        assert_eq!(spares.take(PT_TOUCH), None);
        assert_eq!(spares.take(PT_PEN), Some(3));
        assert_eq!(spares.take(PT_PEN), Some(1));
        assert_eq!(spares.take(PT_PEN), None);
    }

    #[test]
    #[ignore = "requires the Windows synthetic pointer APIs in the test session"]
    fn opens_pen_and_multitouch_devices_without_injecting() -> windows::core::Result<()> {
        let _pen = Device::open(PT_PEN)?;
        let _touch = Device::open(PT_TOUCH)?;
        Ok(())
    }

    /// Windows keeps a handle for every synthetic pointer device the process ever created, so
    /// streams that open pens and touch devices one after another must reuse them. Run in a
    /// desktop session; it injects nothing.
    #[test]
    #[ignore = "requires the Windows synthetic pointer APIs in the test session"]
    fn devices_of_one_stream_after_another_leave_no_handles_behind() -> windows::core::Result<()> {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let handles = || {
            let mut count = 0;
            // SAFETY: the pseudo handle of this process and a local out value.
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }.map(|()| count)
        };
        // Each stream's input runs on its own thread and opens both devices.
        let stream = || {
            std::thread::spawn(|| {
                let _pointers = PointerInput {
                    pen_device: Some(Device::open(PT_PEN)?),
                    touch_device: Some(Device::open(PT_TOUCH)?),
                    ..PointerInput::default()
                };
                Ok::<_, windows::core::Error>(())
            })
            .join()
            .unwrap()
        };
        // A stream that takes over a session starts while the old one still holds its devices.
        let takeover = || {
            let _old = (Device::open(PT_PEN)?, Device::open(PT_TOUCH)?);
            stream()
        };
        // The first streams create the devices and whatever Windows keeps for the threads
        // that use them: on Windows 11 the count settles within ten.
        for _ in 0..10 {
            stream()?;
            takeover()?;
        }
        let before = handles()?;
        for _ in 0..20 {
            stream()?;
            takeover()?;
        }
        let after = handles()?;
        // Without the spares this left 120 handles, one for every device created, and with
        // one spare of a kind 40: each takeover's second pair was destroyed, its handles stayed.
        assert!(
            after <= before + 2,
            "{before} handles before, {after} after 20 streams and 20 takeovers"
        );
        Ok(())
    }
}
