//! The broker holds the device file and returns only the display coordinates to
//! the authenticated network service. A silent or disconnected peer loses it.
//!
//! The monitor belongs to a stream, not to the worker that captures it: it stays
//! while the console goes from the sign-in screen to the owner's desktop and through
//! a lock, and it is neither plugged nor removed while Windows moves the console.
use super::{PipeKind, broker, broker_pid, connect_pipe, ipc, stream_console};
use crate::platform::windows::{
    display::{
        Target, active_console_settled,
        lease::{HEARTBEAT, Lease, MonitorRequest, START_TIMEOUT},
    },
    service::{CapturePipe, read_blob, send},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    os::windows::io::{AsHandle, AsRawHandle},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, HANDLE},
    System::Pipes::PeekNamedPipe,
};

const PULSE: [u8; 1] = [1];
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);
// Longer than the console's 12 s capture deadline, including a slow first frame.
const PEER_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MESSAGE: usize = 1024;
/// How long the console may be out of the stream's hands before the monitor goes.
/// Windows reports no console session for a moment while it moves the console.
const HANDOVER_GRACE: Duration = Duration::from_secs(5);
/// The longest a monitor outlives its lease while the console settles.
const RELEASE_WAIT: Duration = Duration::from_secs(4);

#[derive(Serialize, Deserialize)]
struct Request {
    monitor: MonitorRequest,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Granted(Target),
    Rejected(String),
}

pub(in crate::platform::windows) struct RemoteLease {
    pipe: CapturePipe<'static>,
    pulse: Pulse,
    pub(in crate::platform::windows) target: Target,
}

/// Where the heartbeat with the broker stands. The stream's video thread renews the
/// lease, so it never waits for the reply: the broker checks the console owner and the
/// driver before answering, and a blocking round trip cost a frame every two seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pulse {
    /// The next heartbeat is due at this time.
    Due(Instant),
    /// A heartbeat was sent; the broker must answer by this time.
    Sent(Instant),
}

/// The lease channel as the heartbeat sees it.
trait Heartbeat {
    fn send_pulse(&mut self, deadline: Instant) -> Result<()>;
    fn reply_ready(&self) -> Result<bool>;
    fn read_reply(&mut self, deadline: Instant) -> Result<()>;
}

impl Heartbeat for CapturePipe<'_> {
    fn send_pulse(&mut self, deadline: Instant) -> Result<()> {
        self.deadline = deadline;
        self.write_all(&PULSE)?;
        Ok(())
    }
    fn reply_ready(&self) -> Result<bool> {
        let mut available = 0;
        // SAFETY: the handle is the open lease pipe; only the byte count is written.
        unsafe {
            PeekNamedPipe(
                HANDLE(self.as_raw_handle()),
                None,
                0,
                None,
                Some(&mut available),
                None,
            )
        }?;
        Ok(available > 0)
    }
    fn read_reply(&mut self, deadline: Instant) -> Result<()> {
        self.deadline = deadline;
        read_pulse(self)
    }
}

/// One step of the heartbeat, at most one pipe call that does not wait for the broker.
fn advance(pulse: Pulse, now: Instant, channel: &mut impl Heartbeat) -> Result<Pulse> {
    match pulse {
        Pulse::Due(at) if now < at => Ok(pulse),
        Pulse::Due(_) => {
            channel.send_pulse(now + RESPONSE_TIMEOUT)?;
            Ok(Pulse::Sent(now + RESPONSE_TIMEOUT))
        }
        Pulse::Sent(deadline) => {
            if !channel.reply_ready()? {
                ensure!(now < deadline, "The broker did not renew the monitor lease");
                return Ok(pulse);
            }
            channel.read_reply(now + RESPONSE_TIMEOUT)?;
            Ok(Pulse::Due(now + HEARTBEAT))
        }
    }
}

impl RemoteLease {
    pub(in crate::platform::windows) fn open(
        monitor: MonitorRequest,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self> {
        let pid = broker_pid();
        ensure!(pid != 0, "The RustyshineConsole service is unavailable");
        let connect_until = Instant::now() + RESPONSE_TIMEOUT;
        let file = loop {
            ensure!(!cancelled(), "Connection ended");
            match connect_pipe(pid, PipeKind::DisplayLease) {
                Ok(file) => break file,
                Err(error)
                    if Instant::now() < connect_until
                        && [ERROR_FILE_NOT_FOUND.0 as i32, ERROR_PIPE_BUSY.0 as i32]
                            .into_iter()
                            .any(|code| error.raw_os_error() == Some(code)) =>
                {
                    thread::sleep(Duration::from_millis(40));
                }
                Err(error) => return Err(error).context("RustyshineConsole lease pipe"),
            }
        };
        let mut pipe = CapturePipe::owned(
            file,
            Instant::now() + START_TIMEOUT + RESPONSE_TIMEOUT,
            cancelled,
        )?;
        send(&mut pipe, &Request { monitor }).context("Sending the lease request to the broker")?;
        let reply =
            read_blob(&mut pipe, MAX_MESSAGE).context("Broker reply to the lease request")?;
        let target = match serde_json::from_slice(&reply)? {
            Reply::Granted(target) => target,
            Reply::Rejected(error) => anyhow::bail!("{error}"),
        };
        Ok(Self {
            pipe,
            pulse: Pulse::Due(Instant::now() + HEARTBEAT),
            target,
        })
    }

    pub(in crate::platform::windows) fn check(&mut self) -> Result<()> {
        self.pulse = advance(self.pulse, Instant::now(), &mut self.pipe)?;
        Ok(())
    }
}

fn read_pulse(pipe: &mut impl Read) -> Result<()> {
    let mut input = [0];
    pipe.read_exact(&mut input)?;
    ensure!(input == PULSE, "Invalid lease renewal");
    Ok(())
}

/// When the console left the stream's hands, if it has.
fn out_of_hands(since: Option<Instant>, ours: bool, now: Instant) -> Option<Instant> {
    (!ours).then(|| since.unwrap_or(now))
}

fn handle(pipe: &mut CapturePipe<'_>) -> Result<()> {
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    let Request { monitor } = serde_json::from_slice(&read_blob(pipe, MAX_MESSAGE)?)?;
    let result = (|| {
        ensure!(
            stream_console() && !monitor.client.is_nil(),
            "A lease is available only on the owner's console and on the sign-in screen"
        );
        ensure!(
            active_console_settled(),
            "Windows is still moving the console"
        );
        Lease::open(monitor)
    })();
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    let lease: Lease = match result {
        Ok(lease) => lease,
        Err(error) => {
            send(pipe, &Reply::Rejected(format!("{error:#}")))?;
            // DisconnectNamedPipe discards unread data. Give the peer a bounded
            // chance to read the diagnostic and close its end first.
            pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
            if let Err(wait_error) = read_pulse(pipe)
                && !peer_closed(&wait_error)
            {
                tracing::debug!("Closing the pipe after a refused lease: {wait_error:#}");
            }
            return Err(error);
        }
    };
    let served = hold(pipe, &lease);
    release(lease);
    served
}

/// Renew the lease for as long as the stream asks and the console stays in its hands.
fn hold(pipe: &mut CapturePipe<'_>, lease: &Lease) -> Result<()> {
    send(pipe, &Reply::Granted(lease.target))?;
    let mut lost = None;
    loop {
        pipe.deadline = Instant::now() + PEER_TIMEOUT;
        if let Err(error) = read_pulse(pipe) {
            if peer_closed(&error) {
                return Ok(());
            }
            return Err(error);
        }
        let now = Instant::now();
        lost = out_of_hands(lost, stream_console(), now);
        ensure!(
            lost.is_none_or(|since| now.duration_since(since) < HANDOVER_GRACE),
            "The console no longer shows the owner's desktop or the sign-in screen"
        );
        lease.check()?;
        pipe.write_all(&PULSE)?;
    }
}

/// Remove the monitor, but not while Windows moves the console: that can leave the
/// display stack unusable until a reboot.
fn release(lease: Lease) {
    let until = Instant::now() + RELEASE_WAIT;
    while !active_console_settled() && Instant::now() < until && !broker::stopping() {
        broker::wait_for_stop(100);
    }
    drop(lease);
}

fn peer_closed(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe
        ) || error.raw_os_error() == Some(ERROR_BROKEN_PIPE.to_hresult().0)
    })
}

pub(super) fn serve() {
    while !broker::stopping() {
        let Err(error) = ipc::display_lease_listener().and_then(serve_listener) else {
            return;
        };
        if !broker::stopping() {
            tracing::debug!("Monitor lease listener: {error:#}");
            broker::wait_for_stop(250);
        }
    }
}

fn serve_listener(mut pipe: CapturePipe<'_>) -> Result<()> {
    while !broker::stopping() {
        let result = ipc::accept_listener(&mut pipe).and_then(|()| handle(&mut pipe));
        if let Err(error) = result
            && !broker::stopping()
        {
            tracing::debug!("Monitor lease pipe: {error:#}");
        }
        ipc::disconnect_listener(pipe.as_handle())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_console_between_two_desktops_keeps_the_monitor_for_the_grace() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        // Windows moves the console: no session for a moment, then the owner's again.
        let lost = out_of_hands(None, false, start);
        assert_eq!(lost, Some(start));
        assert_eq!(out_of_hands(lost, false, start + second * 2), Some(start));
        assert_eq!(out_of_hands(lost, true, start + second * 3), None);
        // A later loss starts its own count.
        assert_eq!(
            out_of_hands(None, false, start + second * 9),
            Some(start + second * 9)
        );
    }

    #[test]
    fn lease_channel_accepts_only_the_heartbeat_byte() {
        assert!(read_pulse(&mut &PULSE[..]).is_ok());
        assert!(read_pulse(&mut &[][..]).is_err());
        assert!(read_pulse(&mut &[2][..]).is_err());
    }

    #[derive(Default)]
    struct FakeBroker {
        sent: u32,
        answered: bool,
        read: u32,
    }

    impl Heartbeat for FakeBroker {
        fn send_pulse(&mut self, _: Instant) -> Result<()> {
            self.sent += 1;
            Ok(())
        }
        fn reply_ready(&self) -> Result<bool> {
            Ok(self.answered)
        }
        fn read_reply(&mut self, _: Instant) -> Result<()> {
            self.read += 1;
            self.answered = false;
            Ok(())
        }
    }

    #[test]
    fn heartbeat_never_waits_for_the_broker() -> Result<()> {
        let start = Instant::now();
        let mut broker = FakeBroker::default();
        let mut pulse = advance(Pulse::Due(start + HEARTBEAT), start, &mut broker)?;
        assert_eq!(pulse, Pulse::Due(start + HEARTBEAT));
        let due = start + HEARTBEAT;
        pulse = advance(pulse, due, &mut broker)?;
        assert_eq!(
            (pulse, broker.sent),
            (Pulse::Sent(due + RESPONSE_TIMEOUT), 1)
        );
        // The frames go on while the broker has not answered yet.
        pulse = advance(pulse, due + Duration::from_millis(8), &mut broker)?;
        assert_eq!(
            (pulse, broker.read),
            (Pulse::Sent(due + RESPONSE_TIMEOUT), 0)
        );
        broker.answered = true;
        let answered = due + Duration::from_millis(16);
        pulse = advance(pulse, answered, &mut broker)?;
        assert_eq!((pulse, broker.read), (Pulse::Due(answered + HEARTBEAT), 1));
        Ok(())
    }

    #[test]
    fn a_silent_broker_ends_the_lease() -> Result<()> {
        let start = Instant::now();
        let mut broker = FakeBroker::default();
        let pulse = advance(Pulse::Due(start), start, &mut broker)?;
        assert!(advance(pulse, start + RESPONSE_TIMEOUT, &mut broker).is_err());
        Ok(())
    }
}
