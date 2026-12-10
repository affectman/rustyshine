use crate::seam::{GamepadFeedback, MotionSensor};
use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, OnceLock},
};

/// Wakes the control loop out of its receive wait, so what the host queued for the
/// client leaves at once instead of after the next client datagram or the receive
/// timeout (5 ms with a gamepad, 25 ms without).
#[derive(Clone, Default)]
pub(crate) struct ControlWake(Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>);

impl ControlWake {
    /// A wake that calls `notify`, for a sender that waits on something other than the
    /// control socket.
    fn calling(notify: impl Fn() + Send + Sync + 'static) -> Self {
        let wake = Self::default();
        let _ = wake.0.set(Box::new(notify));
        wake
    }

    pub(crate) fn wake(&self) {
        if let Some(notify) = self.0.get() {
            notify();
        }
    }

    /// Let [`wake`](Self::wake) reach the control loop that waits on `control`. The loop
    /// ignores the one-byte datagram: it comes from another port than the client's.
    pub(crate) fn bind(&self, control: &UdpSocket) -> std::io::Result<()> {
        let local = control.local_addr()?;
        let ip = match local.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let any: IpAddr = match ip {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let nudge = UdpSocket::bind((any, 0))?;
        nudge.connect(SocketAddr::new(ip, local.port()))?;
        nudge.set_nonblocking(true)?;
        let _ = self.0.set(Box::new(move || {
            // Only a wake-up: a lost datagram leaves the message for the next pass.
            let _ = nudge.send(&[0]);
        }));
        Ok(())
    }
}

/// Effects belong to exactly one stream. A driver callback never waits for a
/// network acknowledgement. Keep short pulses in order; under sustained load
/// preserve the newest motor level (including stop) or sensor rate.
#[derive(Clone, Default)]
pub struct GamepadFeedbackSink {
    queue: Arc<Mutex<VecDeque<GamepadFeedback>>>,
    wake: ControlWake,
}

impl GamepadFeedbackSink {
    /// A sink whose effects wake the control loop that `wake` is bound to.
    pub(crate) fn waking(wake: ControlWake) -> Self {
        Self {
            queue: Arc::default(),
            wake,
        }
    }

    /// A sink that calls `notify` after each effect, for a process that hands the effects
    /// on to the network service: the capture worker of the console.
    pub fn notifying(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self::waking(ControlWake::calling(notify))
    }

    /// No effect is waiting.
    pub fn is_empty(&self) -> bool {
        self.queue.lock().unwrap().is_empty()
    }

    fn key(event: &GamepadFeedback) -> (u16, u8) {
        match *event {
            GamepadFeedback::Rumble { index, .. } => (index, 0),
            GamepadFeedback::MotionRequest { index, sensor, .. } => (
                index,
                match sensor {
                    MotionSensor::Accelerometer => 1,
                    MotionSensor::Gyroscope => 2,
                },
            ),
            GamepadFeedback::TriggerRumble { index, .. } => (index, 3),
            GamepadFeedback::Led { index, .. } => (index, 4),
        }
    }

    pub fn send(&self, event: GamepadFeedback) {
        let target = Self::key(&event);
        if target.0 >= 16 {
            return;
        }
        {
            let mut queue = self.queue.lock().unwrap();
            if let Some((position, _)) = queue
                .iter()
                .enumerate()
                .filter(|(_, e)| Self::key(e) == target)
                .nth(7)
            {
                queue.remove(position);
            }
            queue.push_back(event);
        }
        self.wake.wake();
    }

    pub fn pop(&self) -> Option<GamepadFeedback> {
        self.queue.lock().unwrap().pop_front()
    }

    pub fn clear(&self, index: u16) {
        self.queue
            .lock()
            .unwrap()
            .retain(|e| Self::key(e).0 != index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_feedback_preserves_other_slots_and_the_final_stop() {
        let sink = GamepadFeedbackSink::default();
        let effect = |index, low| GamepadFeedback::Rumble {
            index,
            low,
            high: 0,
        };
        sink.send(effect(1, 42));
        for low in 1..=1000 {
            sink.send(effect(0, low));
        }
        sink.send(effect(0, 0));
        let events: Vec<_> = std::iter::from_fn(|| sink.pop()).collect();
        assert_eq!(events.len(), 9);
        assert_eq!(events[0], effect(1, 42));
        assert_eq!(events[1], effect(0, 1));
        assert_eq!(events.last(), Some(&effect(0, 0)));
        sink.send(effect(0, 65));
        sink.send(effect(1, 195));
        sink.clear(0);
        assert_eq!(sink.pop(), Some(effect(1, 195)));
        assert_eq!(sink.pop(), None);
    }

    #[test]
    fn an_effect_wakes_the_control_socket() -> std::io::Result<()> {
        let control = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        control.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        let wake = ControlWake::default();
        let sink = GamepadFeedbackSink::waking(wake.clone());
        wake.bind(&control)?;
        let started = std::time::Instant::now();
        sink.send(GamepadFeedback::Rumble {
            index: 0,
            low: 1,
            high: 2,
        });
        let mut buffer = [0; 8];
        let (length, from) = control.recv_from(&mut buffer)?;
        assert_eq!(length, 1);
        assert_ne!(from.port(), control.local_addr()?.port());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(sink.pop().is_some());
        Ok(())
    }

    #[test]
    fn a_notifying_sink_reports_each_effect() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let sink = GamepadFeedbackSink::notifying(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        assert!(sink.is_empty());
        for low in [1, 2] {
            sink.send(GamepadFeedback::Rumble {
                index: 0,
                low,
                high: 0,
            });
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(!sink.is_empty());
        while sink.pop().is_some() {}
        assert!(sink.is_empty());
    }
}
