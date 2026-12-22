//! A Moonlight client without a screen for the Rustyshine lab.
//!
//! labclient pair <host> <pin>                 pair and keep the identity for later runs
//! labclient check <host>                      exit 0 when the host still knows this client
//! labclient restart <host>                    ask the host to restart its computer, as the Rustylight button does
//! labclient launch <host> <title>... [leave]  open a catalog entry, wait for its picture and quit it,
//!                                             then the next one at once; with leave the last is not
//!                                             quit: its connection drops and its session stays
//! labclient scenario <host> <kind> [report]   stream the desktop and play a scenario:
//!                                             xbox|ds4|dualsense|input|frame|frame-hevc|login
//!
//! A scenario is a handshake with `pad.exe probe` in the guest: the client sends a marked
//! controller state until the game side answers with feedback that only a seen state
//! explains, then moves on. Nothing depends on timing between the two machines.

use anyhow::{Context, Result, bail};
use rustylight_host::{Host, Identity};
use rustylight_stream::{Config, Event, Input, Stream, StreamOptions, battery};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

/// Moonlight's controller capabilities (LI_CCAP_*).
const ANALOG_TRIGGERS: u16 = 0x01;
const RUMBLE: u16 = 0x02;
const TRIGGER_RUMBLE: u16 = 0x04;
const TOUCHPAD: u16 = 0x08;
const ACCELEROMETER: u16 = 0x10;
const GYROSCOPE: u16 = 0x20;
const BATTERY: u16 = 0x40;
const RGB_LED: u16 = 0x80;
/// Moonlight's button flags.
const A: u32 = 0x1000;
const LB: u32 = 0x0100;
/// The microphone button of a DualSense. Among PlayStation pads only it has one, so the
/// host tells it from a DualShock 4 by this flag.
const MISC: u32 = 0x20_0000;
/// The effect `pad.exe probe dualsense` puts on the right trigger.
const WEAPON: [u8; 11] = [0x25, 0x84, 0, 7, 0, 0, 0, 0, 0, 0, 0];
const STEP_LIMIT: Duration = Duration::from_secs(30);
/// How often a waiting step repeats its state, as a client does while a stick is held.
const RESEND: Duration = Duration::from_millis(50);
/// How long the input scenario holds a key down. The host repeats a held key after 500 ms.
const HELD: Duration = Duration::from_millis(1200);

#[derive(Serialize, Deserialize)]
struct Saved {
    identity: Identity,
    /// The host certificate pinned at pairing, DER as hex.
    certificate: String,
}

fn saved_path() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?;
    Ok(PathBuf::from(base)
        .join("RustyshineLab")
        .join("labclient.json"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["pair", host, pin] => pair(host, pin),
        ["check", host] => check(host),
        ["restart", host] => restart(host),
        ["launch", host, titles @ .., "leave"] if !titles.is_empty() => launch(host, titles, true),
        ["launch", host, titles @ ..] if !titles.is_empty() => launch(host, titles, false),
        ["scenario", host, kind, rest @ ..] => scenario(host, kind, rest.first().copied()),
        _ => Err(anyhow::anyhow!(
            "usage: labclient pair <host> <pin> | check <host> | restart <host> | launch <host> <title>... [leave] | scenario <host> xbox|ds4|dualsense|input|frame|frame-hevc|login [report.json]"
        )),
    };
    match result {
        Ok(()) => {
            println!("PASS");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("FAIL: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn pair(address: &str, pin: &str) -> Result<()> {
    let identity = Identity::generate()?;
    let host = Host::new(address.parse()?, identity.clone(), None)?;
    println!("waiting for the host to accept PIN {pin}");
    let certificate = host.pair(pin).context("pairing")?;
    let path = saved_path()?;
    fs::create_dir_all(path.parent().context("store folder")?)?;
    let saved = Saved {
        identity,
        certificate: hex::encode(certificate),
    };
    fs::write(&path, serde_json::to_vec_pretty(&saved)?)?;
    println!("paired, identity saved to {}", path.display());
    Ok(())
}

/// A guest reset to a checkpoint forgets its pairings; the saved identity is then useless.
fn check(address: &str) -> Result<()> {
    let info = paired(address)?.info()?;
    if !info.paired {
        bail!("{} does not know this client", info.name);
    }
    println!("paired with {}", info.name);
    Ok(())
}

/// The request behind «Перезагрузить компьютер» in Rustylight. The host answers before
/// Windows goes down.
fn restart(address: &str) -> Result<()> {
    paired(address)?.restart()?;
    println!("the host accepted the restart");
    Ok(())
}

/// Open a catalog entry, a game or Desktop, and wait for 30 frames of it: what a device
/// does when its owner picks the entry. A refusal of the host, at the launch or by
/// ending the stream, comes back as the error. Then the session is quit and the next entry
/// opened at once, as when the owner picks another game. With `leave` the last session is not
/// quit: the host keeps it for a minute, as for a device whose connection broke.
fn launch(address: &str, titles: &[&str], leave: bool) -> Result<()> {
    let host = paired(address)?;
    let apps = host.apps()?;
    for (index, title) in titles.iter().enumerate() {
        let app = apps
            .iter()
            .find(|app| app.title == *title)
            .with_context(|| format!("the host lists no {title}"))?;
        let seconds = open(&host, app.id, !leave || index + 1 < titles.len())?;
        println!("streamed {title}: 30 frames in {seconds:.1} s");
    }
    Ok(())
}

/// Stream one catalog entry until 30 frames of it have come. Returns the seconds it took.
fn open(host: &Host, app: i32, quit: bool) -> Result<f64> {
    let launch = host.start(app, false, 1280, 720, 60)?;
    let stream = Stream::connect_with_options(
        Config {
            url: launch.url,
            key: launch.key,
            key_id: launch.key_id,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8_000,
            hevc: false,
        },
        StreamOptions::default(),
        Some(launch.remote),
    )?;
    let mut run = Run {
        stream,
        started: Instant::now(),
        steps: Vec::new(),
        feedback: Vec::new(),
        frames: 0,
        video: None,
        marks: Vec::new(),
    };
    let outcome = run.wait_frames(30);
    let seconds = run.started.elapsed().as_secs_f64();
    drop(run);
    if quit {
        let _ = host.cancel();
    }
    outcome.map(|()| seconds)
}

fn paired(address: &str) -> Result<Host> {
    let path = saved_path()?;
    let saved: Saved = serde_json::from_slice(
        &fs::read(&path)
            .with_context(|| format!("{} (run labclient pair first)", path.display()))?,
    )?;
    Host::new(
        address.parse()?,
        saved.identity,
        Some(hex::decode(saved.certificate)?),
    )
}

/// One streaming session and what it has seen so far.
struct Run {
    stream: Stream,
    started: Instant,
    steps: Vec<Value>,
    feedback: Vec<Value>,
    frames: u64,
    /// Access units with their arrival in ms since `started`, kept only for `frame`.
    video: Option<Vec<(f64, Vec<u8>)>>,
    /// When the scenario pressed its keys, in the same ms.
    marks: Vec<f64>,
}

impl Run {
    fn ms_exact(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    /// Read events for `span`, as a hand would wait between presses.
    fn pump(&mut self, span: Duration) -> Result<()> {
        let until = Instant::now() + span;
        while let Ok(event) = self
            .stream
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            self.record(&event)?;
        }
        Ok(())
    }

    fn ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Wait until `done` accepts an event, sending `state()` every 50 ms meanwhile.
    fn step(
        &mut self,
        name: &str,
        state: &dyn Fn() -> Vec<Input>,
        done: &dyn Fn(&Event) -> bool,
    ) -> Result<()> {
        let began = Instant::now();
        let mut next_send = began;
        loop {
            if began.elapsed() > STEP_LIMIT {
                bail!("step {name}: no answer in {} s", STEP_LIMIT.as_secs());
            }
            if Instant::now() >= next_send {
                for input in state() {
                    self.stream.send(input)?;
                }
                next_send += RESEND;
            }
            let Ok(event) = self.stream.recv_timeout(Duration::from_millis(5)) else {
                continue;
            };
            if self.record(&event)? && done(&event) {
                let ms = began.elapsed().as_millis() as u64;
                println!("ok   {name}: {ms} ms");
                self.steps.push(json!({ "step": name, "ms": ms }));
                return Ok(());
            }
        }
    }

    /// Wait until `count` video frames arrived: then the host has started input too.
    fn wait_frames(&mut self, count: u64) -> Result<()> {
        let began = Instant::now();
        while self.frames < count {
            if began.elapsed() > STEP_LIMIT {
                bail!(
                    "only {} video frames in {} s",
                    self.frames,
                    STEP_LIMIT.as_secs()
                );
            }
            if let Ok(event) = self.stream.recv_timeout(Duration::from_millis(20)) {
                self.record(&event)?;
            }
        }
        Ok(())
    }

    /// Send inputs with a pause after each, as a hand would, reading events meanwhile.
    fn type_out(&mut self, inputs: Vec<Input>, pause: Duration) -> Result<()> {
        for input in inputs {
            self.stream.send(input)?;
            let until = Instant::now() + pause;
            while let Ok(event) = self
                .stream
                .recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                self.record(&event)?;
            }
        }
        Ok(())
    }

    /// Count video, keep feedback, stop on errors. Returns whether it was feedback.
    fn record(&mut self, event: &Event) -> Result<bool> {
        let at = self.ms();
        let entry = match event {
            Event::Video(unit) => {
                self.frames += 1;
                let at = self.ms_exact();
                if let Some(video) = &mut self.video {
                    video.push((at, unit.clone()));
                }
                return Ok(false);
            }
            Event::GamepadRumble { slot, low, high } => {
                json!({ "ms": at, "rumble": [slot, low, high] })
            }
            Event::GamepadTriggerRumble { slot, left, right } => {
                json!({ "ms": at, "trigger_rumble": [slot, left, right] })
            }
            Event::GamepadMotionRequest {
                slot,
                sensor,
                rate_hz,
            } => json!({ "ms": at, "motion_request": [slot, sensor, rate_hz] }),
            Event::GamepadLed { slot, rgb } => json!({ "ms": at, "led": [slot, rgb] }),
            Event::GamepadTriggerEffects { slot, left, right } => {
                json!({ "ms": at, "trigger_effects": [slot, left, right] })
            }
            Event::HostEnded(reason) => bail!("the host ended the stream: {reason}"),
            Event::Error(message) => bail!("transport: {message}"),
            _ => return Ok(false),
        };
        self.feedback.push(entry);
        Ok(true)
    }
}

fn scenario(address: &str, kind: &str, report: Option<&str>) -> Result<()> {
    let host = paired(address)?;
    let app = host
        .apps()?
        .into_iter()
        .find(|app| app.title == "Desktop")
        .context("the host lists no Desktop")?;
    let launch = host.start(app.id, false, 1280, 720, 60)?;
    let stream = Stream::connect_with_options(
        Config {
            url: launch.url,
            key: launch.key,
            key_id: launch.key_id,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8_000,
            hevc: kind == "frame-hevc",
        },
        StreamOptions::default(),
        Some(launch.remote),
    )?;
    let mut run = Run {
        stream,
        started: Instant::now(),
        steps: Vec::new(),
        feedback: Vec::new(),
        frames: 0,
        video: kind.starts_with("frame").then(Vec::new),
        marks: Vec::new(),
    };
    let outcome = match kind {
        "xbox" => xbox(&mut run),
        "input" => input(&mut run),
        "frame" | "frame-hevc" => frame(&mut run),
        "login" => login(&mut run),
        "ds4" => playstation(&mut run, false),
        "dualsense" => playstation(&mut run, true),
        other => Err(anyhow::anyhow!("unknown scenario {other}")),
    };
    let seconds = run.started.elapsed().as_secs_f64();
    // The recording goes next to the report as one elementary stream; the index says where each
    // access unit starts and when it arrived.
    let mut index = Vec::new();
    if let (Some(video), Some(path)) = (&run.video, report) {
        let mut stream = Vec::new();
        for (at, unit) in video {
            index.push(json!([at, stream.len(), unit.len()]));
            stream.extend_from_slice(unit);
        }
        fs::write(format!("{path}.video"), stream)?;
    }
    let summary = json!({
        "video_index": index,
        "marks": run.marks,
        "scenario": kind,
        "codec": if kind == "frame-hevc" { "hevc" } else { "h264" },
        "ok": outcome.is_ok(),
        "error": outcome.as_ref().err().map(|e| format!("{e:#}")),
        "steps": run.steps,
        "feedback": run.feedback,
        "video_frames": run.frames,
        "video_fps": run.frames as f64 / seconds,
        "seconds": seconds,
    });
    println!(
        "info video: {} frames in {seconds:.1} s ({:.1} fps)",
        run.frames,
        run.frames as f64 / seconds
    );
    drop(run);
    let _ = host.cancel();
    if let Some(path) = report {
        fs::write(path, serde_json::to_vec_pretty(&summary)?)?;
    }
    outcome
}

/// Keyboard, mouse and Unicode text into InputProbe.ps1's window on the guest desktop. The
/// probe records what arrives and the lab compares; the client only has to send it in order.
fn input(run: &mut Run) -> Result<()> {
    run.wait_frames(30)?;
    println!("ok   video flowing: {} frames", run.frames);
    let key = |code: u16| {
        [
            Input::Key { code, down: true },
            Input::Key { code, down: false },
        ]
    };
    let click = |button: u8| {
        [
            Input::MouseButton { button, down: true },
            Input::MouseButton {
                button,
                down: false,
            },
        ]
    };
    let pause = Duration::from_millis(30);
    // A click in the middle gives the probe window the keyboard focus.
    let mut inputs = vec![Input::MouseAbsolute {
        x: 640,
        y: 360,
        width: 1280,
        height: 720,
    }];
    inputs.extend(click(1));
    // a b c 1 2 3 Enter, by Windows virtual-key code.
    for code in [0x41, 0x42, 0x43, 0x31, 0x32, 0x33, 0x0d] {
        inputs.extend(key(code));
    }
    run.type_out(inputs, pause)?;
    // H held down, as a finger holds Backspace: the client sends the press and the release,
    // and the host repeats the key between them.
    run.stream.send(Input::Key {
        code: 0x48,
        down: true,
    })?;
    run.pump(HELD)?;
    run.stream.send(Input::Key {
        code: 0x48,
        down: false,
    })?;
    run.pump(pause)?;
    let mut inputs = vec![Input::Utf8Text("Привет 🎮".into())];
    for _ in 0..5 {
        inputs.push(Input::MouseMove { i: 20, j: 10 });
    }
    inputs.extend(click(3));
    inputs.push(Input::Scroll(120));
    inputs.push(Input::Scroll(-240));
    // A quarter of the picture in from its top left, past any bars: the probe checks where
    // this middle click lands on a screen of another shape.
    inputs.push(Input::MouseAbsolute {
        x: 400,
        y: 180,
        width: 1280,
        height: 720,
    });
    inputs.extend(click(2));
    run.type_out(inputs, pause)?;
    // F12 ends the probe.
    run.type_out(Vec::from(key(0x7b)), pause)?;
    run.pump(Duration::from_secs(1))?;
    println!("ok   input sent");
    Ok(())
}

/// The Windows sign-in screen: type the password from `LABCLIENT_PASSWORD` and watch the same
/// stream carry on. The password is letters and digits the keyboard types without Shift.
/// The report lists the frames of every second after Enter. The client does not look at the
/// picture: that Windows signed in is checked in the guest, where the user's session must
/// be the console.
fn login(run: &mut Run) -> Result<()> {
    let password = std::env::var("LABCLIENT_PASSWORD").context("LABCLIENT_PASSWORD")?;
    let watch = std::env::var("LABCLIENT_WATCH_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(30u64);
    run.wait_frames(30)?;
    println!("ok   video flowing: {} frames", run.frames);
    // The lab may lock the desktop under a running stream before the password goes in.
    let wait = std::env::var("LABCLIENT_WAIT_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0u64);
    run.pump(Duration::from_secs(wait))?;
    let key = |code: u16| {
        [
            Input::Key { code, down: true },
            Input::Key { code, down: false },
        ]
    };
    // Space lifts the lock screen. Where the password box is already open it types a
    // space, which Backspace takes out again. A tap: a key held down repeats, and the
    // box would fill with spaces.
    run.type_out(Vec::from(key(0x20)), Duration::from_millis(40))?;
    run.pump(Duration::from_secs(4))?;
    let mut inputs = Vec::from(key(0x08));
    for character in password.chars() {
        let code = match character {
            'a'..='z' => character.to_ascii_uppercase() as u16,
            '0'..='9' => character as u16,
            _ => bail!("LABCLIENT_PASSWORD takes lowercase letters and digits only"),
        };
        inputs.extend(key(code));
    }
    run.type_out(inputs, Duration::from_millis(40))?;
    run.marks.push(run.ms_exact());
    run.type_out(Vec::from(key(0x0d)), Duration::ZERO)?;
    let mut last = 0;
    for second in 0..watch {
        let before = run.frames;
        run.pump(Duration::from_secs(1))?;
        last = run.frames - before;
        run.steps.push(json!({ "second": second, "frames": last }));
    }
    if last == 0 {
        bail!("no video in the last second: the stream did not survive the sign-in");
    }
    println!("ok   password sent, video flows {watch} s later");
    Ok(())
}

/// The picture: FrameProbe.ps1 shows a known pattern and flips its centre square on Space.
/// The client records the video and notes when it pressed; frame_check.py does the rest.
fn frame(run: &mut Run) -> Result<()> {
    run.wait_frames(30)?;
    println!("ok   video flowing: {} frames", run.frames);
    let key = |code: u16, down: bool| Input::Key { code, down };
    // Focus, then let the unchanged pattern stream for a moment.
    for input in [
        Input::MouseAbsolute {
            x: 640,
            y: 360,
            width: 1280,
            height: 720,
        },
        Input::MouseButton {
            button: 1,
            down: true,
        },
        Input::MouseButton {
            button: 1,
            down: false,
        },
    ] {
        run.stream.send(input)?;
    }
    run.pump(Duration::from_millis(800))?;
    // Forty presses 400 ms apart, enough for a stable p95; the slowest frame seen so far
    // took 64 ms. LABCLIENT_PRESSES changes the count.
    let presses = std::env::var("LABCLIENT_PRESSES")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(40);
    for _ in 0..presses {
        let at = run.ms_exact();
        run.marks.push(at);
        run.stream.send(key(0x20, true))?;
        run.stream.send(key(0x20, false))?;
        run.pump(Duration::from_millis(400))?;
    }
    run.stream.send(key(0x7b, true))?;
    run.stream.send(key(0x7b, false))?;
    run.pump(Duration::from_millis(500))?;
    println!(
        "ok   {} presses sent, {} frames recorded",
        run.marks.len(),
        run.frames
    );
    Ok(())
}

/// The probe reads XInput: a marked state, then a held combination, then a disconnect.
/// It answers each state it sees with vibration that only that state explains.
fn xbox(run: &mut Run) -> Result<()> {
    let arrival = || Input::GamepadArrival {
        slot: 0,
        kind: 1,
        capabilities: ANALOG_TRIGGERS | RUMBLE | TRIGGER_RUMBLE,
        supported_buttons: 0xffff,
    };
    let state = |buttons, lt, lx| Input::GamepadSlot {
        slot: 0,
        buttons,
        lt,
        rt: 0,
        lx,
        ly: 0,
        rx: 0,
        ry: 0,
    };
    run.stream.send(arrival())?;
    // XInputSetState(0x8000, 0x4000) comes back as 50 % and 25 %.
    run.step("xbox marker reaches XInput", &|| vec![state(0, 0, 11111)], &|e| {
        matches!(e, Event::GamepadRumble { slot: 0, low, high } if *low > 0x7000 && (0x3000..0x5000).contains(high))
    })?;
    // Then XInputSetState(0x2000, 0xC000): 12 % and 75 %, which no other writer sends.
    run.step(
        "xbox A+LB+LT reach XInput",
        &|| vec![state(A | LB, 200, -22222)],
        &|e| {
            matches!(e, Event::GamepadRumble { slot: 0, low, high }
                if (0x1000..0x2800).contains(low) && *high > 0xB000)
        },
    )?;
    run.stream.send(Input::GamepadSlotDisconnect(0))?;
    Ok(())
}

/// The probe reads the pad in HID: buttons, motion, touch and battery together, then
/// writes a light bar colour and motors that the client must receive. A DualSense also
/// gets an effect on its right trigger, right before the colour.
fn playstation(run: &mut Run, dualsense: bool) -> Result<()> {
    let name = if dualsense { "dualsense" } else { "ds4" };
    let own = if dualsense { MISC } else { 0 };
    run.stream.send(Input::GamepadArrival {
        slot: 0,
        kind: 2,
        capabilities: RUMBLE | TOUCHPAD | ACCELEROMETER | GYROSCOPE | BATTERY | RGB_LED,
        supported_buttons: 0x1f_ffff | own,
    })?;
    let held = || {
        vec![
            Input::GamepadSlot {
                slot: 0,
                buttons: A | own,
                lt: 0,
                rt: 0,
                lx: 0,
                ly: 0,
                rx: 0,
                ry: 0,
            },
            Input::GamepadBattery {
                slot: 0,
                state: battery::DISCHARGING,
                percent: 40,
            },
            Input::GamepadMotion {
                slot: 0,
                sensor: 2,
                axes: [90., 0., 0.],
            },
            Input::GamepadMotion {
                slot: 0,
                sensor: 1,
                axes: [0., 9.80665, 0.],
            },
            Input::GamepadTouch {
                slot: 0,
                action: 3,
                finger: 7,
                x: 0.5,
                y: 0.5,
                pressure: 1.,
            },
        ]
    };
    // The motion request says the pad is attached. A finger goes down only then, as a player's
    // would: before the stream is ready the host keeps the arrival and state, not touches.
    let before_touch = || held().into_iter().take(4).collect();
    run.step(
        &format!("{name} motion requested at 250 Hz"),
        &before_touch,
        &|e| {
            matches!(
                e,
                Event::GamepadMotionRequest {
                    slot: 0,
                    rate_hz: 250,
                    ..
                }
            )
        },
    )?;
    run.stream.send(Input::GamepadTouch {
        slot: 0,
        action: 1,
        finger: 7,
        x: 0.5,
        y: 0.5,
        pressure: 1.,
    })?;
    if dualsense {
        run.step(
            "dualsense state reaches HID, the trigger effect comes back",
            &held,
            &|e| {
                matches!(
                    e,
                    Event::GamepadTriggerEffects {
                        slot: 0,
                        left: None,
                        right: Some(WEAPON)
                    }
                )
            },
        )?;
    }
    run.step(
        &format!("{name} state reaches HID, light bar comes back"),
        &held,
        &|e| {
            matches!(
                e,
                Event::GamepadLed {
                    slot: 0,
                    rgb: [10, 20, 30]
                }
            )
        },
    )?;
    let released = || {
        vec![Input::GamepadSlot {
            slot: 0,
            buttons: 0,
            lt: 0,
            rt: 0,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
        }]
    };
    run.stream.send(Input::GamepadTouch {
        slot: 0,
        action: 2,
        finger: 7,
        x: 0.5,
        y: 0.5,
        pressure: 0.,
    })?;
    run.step(&format!("{name} release reaches HID"), &released, &|e| {
        matches!(e, Event::GamepadRumble { slot: 0, low, high } if *low == 120 * 257 && *high == 60 * 257)
    })?;
    run.stream.send(Input::GamepadSlotDisconnect(0))?;
    if dualsense {
        // A controller keeps the last effect, so the host takes it off with the pad.
        run.step("dualsense leaves its triggers free", &Vec::new, &|e| {
            matches!(
                e,
                Event::GamepadTriggerEffects {
                    slot: 0,
                    right: Some([5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                    ..
                }
            )
        })?;
    }
    Ok(())
}
