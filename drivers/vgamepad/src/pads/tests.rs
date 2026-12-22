use super::*;
use rustyshine_gamepad_wire::{Hat, ds4, dualsense, playstation::InputReport, xbox};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<Event>>,
    contexts: Mutex<HashMap<usize, usize>>,
    next: Mutex<usize>,
    refuse: AtomicBool,
    /// Ask for the next report from inside `submit`, as VHF may.
    reenter: AtomicBool,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Created(usize, Profile, Vec<String>),
    Started(usize),
    Submitted(usize, Vec<u8>),
    Deleted(usize),
}

impl Fake {
    fn pad(&self, handle: usize) -> &Pad {
        let context = lock(&self.contexts)[&handle];
        // SAFETY: the context stays alive until `delete`, and tests stop calling it before.
        unsafe { &*(context as *const Pad) }
    }

    fn take(&self) -> Vec<Event> {
        std::mem::take(&mut *lock(&self.log))
    }
}

impl Vhf for Arc<Fake> {
    fn create(&self, pad: &Spec, context: *const c_void) -> Result<usize, i32> {
        if self.refuse.load(Ordering::Relaxed) {
            return Err(STATUS_INSUFFICIENT_RESOURCES);
        }
        let mut next = lock(&self.next);
        *next += 1;
        lock(&self.contexts).insert(*next, context as usize);
        lock(&self.log).push(Event::Created(*next, pad.profile, pad.hardware_ids.clone()));
        Ok(*next)
    }

    fn start(&self, handle: usize) -> i32 {
        lock(&self.log).push(Event::Started(handle));
        STATUS_SUCCESS
    }

    fn submit(&self, handle: usize, report: &[u8]) -> i32 {
        lock(&self.log).push(Event::Submitted(handle, report.to_vec()));
        if self.reenter.load(Ordering::Relaxed) {
            self.pad(handle).ready();
        }
        STATUS_SUCCESS
    }

    fn delete(&self, handle: usize) {
        lock(&self.contexts).remove(&handle);
        lock(&self.log).push(Event::Deleted(handle));
    }
}

type Woken = Arc<Mutex<Vec<File>>>;

fn pads() -> (Pads, Arc<Fake>, Woken) {
    let fake = Arc::new(Fake::default());
    let woken = Woken::default();
    let sink = woken.clone();
    let pads = Pads::new(
        Box::new(fake.clone()),
        Box::new(move |file| lock(&sink).push(file)),
        [0, 1, 0, 0],
    );
    pads.attach(None);
    (pads, fake, woken)
}

fn plug(pads: &Pads, file: File, profile: Profile) -> Result<u16, Status> {
    let mut output = [0; wire::PAD_LEN];
    let request = Plug {
        profile,
        client_index: 0,
        address: [2, 0, 0, 0, 0, 1],
    }
    .encode();
    pads.control(file, wire::PLUG, &request, &mut output)?;
    Ok(wire::decode_pad(&output).unwrap())
}

fn report(pads: &Pads, file: File, pad: u16, bytes: &[u8]) -> Result<usize, Status> {
    pads.control(file, wire::REPORT, &wire::report(pad, bytes), &mut [])
}

fn xbox_with(buttons: u16, lx: i16) -> Vec<u8> {
    let mut report = xbox::Input::neutral();
    report.set_sticks([lx, 0, 0, 0]);
    report.set_buttons(Hat::Neutral, buttons, false);
    report.0.to_vec()
}

fn submitted(events: &[Event]) -> Vec<Vec<u8>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Submitted(_, report) => Some(report.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn reports_wait_for_vhf_and_keep_every_transition() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 7, Profile::Xbox).unwrap();
    let events = fake.take();
    assert_eq!(
        events,
        [
            Event::Created(
                1,
                Profile::Xbox,
                xbox::HARDWARE_IDS.map(String::from).to_vec()
            ),
            Event::Started(1)
        ]
    );
    let press = xbox_with(xbox::button::A, 0);
    let release = xbox_with(0, 0);
    report(&pads, 7, pad, &press).unwrap();
    report(&pads, 7, pad, &release).unwrap();
    assert!(
        submitted(&fake.take()).is_empty(),
        "nothing goes out before VHF asks"
    );
    fake.pad(1).ready();
    fake.pad(1).ready();
    assert_eq!(submitted(&fake.take()), [press, release.clone()]);
    fake.pad(1).ready();
    report(&pads, 7, pad, &release).unwrap();
    assert_eq!(
        submitted(&fake.take()),
        [release],
        "a waiting VHF gets the report at once"
    );
}

#[test]
fn a_backlog_merges_analog_motion_but_not_presses() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 7, Profile::Xbox).unwrap();
    for lx in 0..MERGE_DEPTH as i16 {
        report(&pads, 7, pad, &xbox_with(0, lx)).unwrap();
    }
    for lx in 100..200 {
        report(&pads, 7, pad, &xbox_with(0, lx)).unwrap();
    }
    report(&pads, 7, pad, &xbox_with(xbox::button::B, 7)).unwrap();
    for _ in 0..BACKLOG + 10 {
        report(&pads, 7, pad, &xbox_with(xbox::button::B, 9)).unwrap();
        report(&pads, 7, pad, &xbox_with(0, 9)).unwrap();
    }
    fake.take();
    for _ in 0..2 * BACKLOG {
        fake.pad(1).ready();
    }
    let sent = submitted(&fake.take());
    assert_eq!(sent.len(), BACKLOG, "the oldest transitions give way first");
    assert_eq!(
        sent.last(),
        Some(&xbox_with(0, 9)),
        "the latest state always arrives"
    );
}

#[test]
fn ds4_repeats_its_state_every_four_milliseconds_with_its_own_clock() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 3, Profile::Ds4).unwrap();
    let mut state = ds4::Input::neutral();
    state.set_buttons(Hat::Up, ds4::button::CROSS);
    report(&pads, 3, pad, &state.0).unwrap();
    fake.take();
    let wait = pads.tick().expect("a DS4 is plugged");
    assert!(
        wait <= Duration::from_millis(1),
        "VHF is busy: look again soon"
    );
    assert!(submitted(&fake.take()).is_empty(), "VHF has not asked yet");
    fake.pad(1).ready();
    pads.tick();
    assert_eq!(
        submitted(&fake.take()).len(),
        1,
        "the queued press, not a repeat"
    );
    fake.pad(1).ready();
    let wait = pads.tick().unwrap();
    assert!(submitted(&fake.take()).is_empty(), "not 4 ms yet");
    assert!(
        wait > Duration::from_millis(3) && wait <= Duration::from_millis(4),
        "{wait:?}"
    );
    std::thread::sleep(Duration::from_millis(5));
    pads.tick();
    let sent = submitted(&fake.take());
    let repeated = ds4::Input(sent[0].clone().try_into().unwrap());
    assert_eq!(repeated.buttons(), ds4::button::CROSS);
    assert_eq!(repeated.counter(), 1);
    assert!(repeated.timestamp() > 0);
}

#[test]
fn a_dualsense_streams_like_the_ds4_with_its_own_clock() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 3, Profile::DualSense).unwrap();
    let mut state = dualsense::Input::neutral();
    state.set_buttons(Hat::Up, dualsense::button::CROSS);
    report(&pads, 3, pad, &state.0).unwrap();
    fake.take();
    fake.pad(1).ready();
    std::thread::sleep(Duration::from_millis(5));
    fake.pad(1).ready();
    assert!(pads.tick().is_some());
    let sent: Vec<_> = submitted(&fake.take())
        .into_iter()
        .map(|report| dualsense::Input(report.try_into().unwrap()))
        .collect();
    assert_eq!(sent.len(), 2, "the press, then its repeat");
    assert!(
        sent.iter()
            .all(|report| report.buttons() == dualsense::button::CROSS)
    );
    assert_eq!((sent[0].counter(), sent[1].counter()), (0, 1));
    let ticks = sent[1].timestamp() - sent[0].timestamp();
    assert!(
        (12_000..90_000).contains(&ticks),
        "three ticks a microsecond: {ticks}"
    );
    let pairing = fake.pad(1).feature(0x09).unwrap();
    assert_eq!(pairing[1..7], [1, 0, 0, 0, 0, 2]);
}

#[test]
fn pads_belong_to_the_handle_that_plugged_them() {
    let (pads, fake, _) = pads();
    let mine = plug(&pads, 1, Profile::Xbox).unwrap();
    let theirs = plug(&pads, 2, Profile::Ds4).unwrap();
    let neutral = Profile::Xbox.neutral();
    assert_eq!(
        report(&pads, 2, mine, &neutral),
        Err(Status(STATUS_NOT_FOUND))
    );
    assert_eq!(
        pads.control(2, wire::UNPLUG, &wire::unplug(mine), &mut []),
        Err(Status(STATUS_NOT_FOUND))
    );
    assert_eq!(
        report(&pads, 1, mine, &Profile::Ds4.neutral()),
        Err(Status(STATUS_INVALID_PARAMETER)),
        "the report must be the pad's own"
    );
    let watched = Arc::downgrade(
        &lock(&pads.inner.table).slots[usize::from(mine & 15)]
            .as_ref()
            .unwrap()
            .pad
            .clone(),
    );
    fake.take();
    pads.file_closed(1);
    assert_eq!(fake.take(), [Event::Deleted(1)]);
    assert!(
        watched.upgrade().is_none(),
        "VHF's reference went with the device"
    );
    assert_eq!(report(&pads, 2, theirs, &Profile::Ds4.neutral()), Ok(0));
    pads.detach();
    assert_eq!(fake.take(), [Event::Deleted(2)]);
    assert_eq!(
        plug(&pads, 2, Profile::Ds4),
        Err(Status(STATUS_DEVICE_NOT_READY))
    );
}

#[test]
fn output_reports_wake_their_owner_and_coalesce() {
    let (pads, fake, woken) = pads();
    let pad = plug(&pads, 5, Profile::Xbox).unwrap();
    fake.pad(1).output(&[3, 0x0c, 0, 0, 10, 10, 0, 0, 0]);
    fake.pad(1).output(&[3, 0x0c, 0, 0, 90, 20, 0, 0, 0]);
    assert_eq!(*lock(&woken), [5, 5]);
    assert_eq!(
        pads.take_feedback(5),
        Some(Feedback {
            pad,
            report: vec![3, 0x0c, 0, 0, 90, 20, 0, 0, 0]
        })
    );
    assert_eq!(pads.take_feedback(5), None);
    fake.pad(1).output(&[3, 0x0c, 0, 0, 1, 1, 0, 0, 0]);
    pads.control(5, wire::UNPLUG, &wire::unplug(pad), &mut [])
        .unwrap();
    assert_eq!(
        pads.take_feedback(5),
        None,
        "an unplugged pad says nothing more"
    );
}

#[test]
fn a_light_bar_write_does_not_cost_the_trigger_effect_before_it() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 5, Profile::DualSense).unwrap();
    // The flags of the first byte, a value for the right trigger, one for the light bar.
    let output = |flags: [u8; 2], trigger: u8, red: u8| {
        let mut report = vec![0; dualsense::OUTPUT_LEN];
        report[..3].copy_from_slice(&[dualsense::OUTPUT_ID, flags[0], flags[1]]);
        report[dualsense::output::RIGHT_TRIGGER] = trigger;
        report[dualsense::output::LIGHTBAR] = red;
        report
    };
    let (trigger, light, both) = ([0x04, 0], [0, 0x04], [0x04, 0x04]);
    for report in [
        output(both, 1, 1),
        output(trigger, 0x21, 0),
        output(light, 0, 10),
        output(light, 0, 20),
        output(both, 0x26, 30),
    ] {
        fake.pad(1).output(&report);
    }
    let waiting: Vec<_> = std::iter::from_fn(|| pads.take_feedback(5))
        .map(|feedback| {
            assert_eq!(feedback.pad, pad);
            feedback.report
        })
        .collect();
    assert_eq!(
        waiting,
        [
            output(trigger, 0x21, 0),
            output(light, 0, 20),
            output(both, 0x26, 30)
        ],
        "the newest of each kind, and the last write last"
    );
}

#[test]
fn a_ready_call_inside_submit_sends_the_next_report() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 9, Profile::Xbox).unwrap();
    let reports: Vec<_> = (1..=3)
        .map(|lx| xbox_with(xbox::button::A * (lx as u16 % 2), lx))
        .collect();
    for r in &reports {
        report(&pads, 9, pad, r).unwrap();
    }
    fake.take();
    fake.reenter.store(true, Ordering::Relaxed);
    fake.pad(1).ready();
    assert_eq!(submitted(&fake.take()), reports);
}

#[test]
fn a_refused_device_frees_its_slot() {
    let (pads, fake, _) = pads();
    fake.refuse.store(true, Ordering::Relaxed);
    assert_eq!(
        plug(&pads, 1, Profile::Ds4),
        Err(Status(STATUS_INSUFFICIENT_RESOURCES))
    );
    let mut output = [0; wire::CAPABILITIES_LEN];
    pads.control(1, wire::QUERY, &wire::query(), &mut output)
        .unwrap();
    let capabilities = wire::Capabilities::decode(&output).unwrap();
    assert_eq!((capabilities.free, capabilities.driver), (16, [0, 1, 0, 0]));
    assert_eq!(
        capabilities.profiles,
        Profile::Xbox.bit() | Profile::Ds4.bit() | Profile::DualSense.bit()
    );
    fake.refuse.store(false, Ordering::Relaxed);
    for _ in 0..wire::MAX_PADS {
        plug(&pads, 1, Profile::Ds4).unwrap();
    }
    assert_eq!(
        plug(&pads, 1, Profile::Ds4),
        Err(Status(STATUS_INSUFFICIENT_RESOURCES))
    );
}

#[test]
fn ds4_answers_features_and_xbox_has_none() {
    let (pads, fake, _) = pads();
    plug(&pads, 1, Profile::Ds4).unwrap();
    plug(&pads, 1, Profile::Xbox).unwrap();
    let pairing = fake.pad(1).feature(0x12).unwrap();
    assert_eq!(pairing[1..7], [1, 0, 0, 0, 0, 2]);
    assert_eq!(fake.pad(2).feature(0x12), None);
    assert_eq!(multi_sz(&["A".into(), "BC".into()]), [65, 0, 66, 67, 0, 0]);
}

#[test]
fn a_new_xbox_pad_repeats_its_state_until_xinput_has_it() {
    let (pads, fake, _) = pads();
    let pad = plug(&pads, 4, Profile::Xbox).unwrap();
    let held = xbox_with(xbox::button::LB, 0);
    report(&pads, 4, pad, &held).unwrap();
    fake.pad(1).ready();
    fake.pad(1).ready();
    fake.take();
    std::thread::sleep(XBOX_STARTUP_INTERVAL);
    assert!(pads.tick().is_some());
    assert_eq!(
        submitted(&fake.take()),
        [held],
        "a held button reaches a late reader"
    );
    lock(&fake.pad(1).state).sent = None;
    // Past the startup window the pad goes quiet until something changes.
    let late = Instant::now() + XBOX_STARTUP;
    assert_eq!(fake.pad(1).repeat(late), None);
    assert!(submitted(&fake.take()).is_empty());
}
