//! The phase of the capture clock. DWM composes the desktop on the display's refresh;
//! a capture tick that comes just after each composition takes every frame fresh,
//! while a tick at a fixed, arbitrary phase makes each frame wait up to a period.
use std::time::{Duration, Instant};

/// How long after a composition a tick should come: DWM has handed the update to
/// desktop duplication by then.
pub(crate) const PRESENT_MARGIN: Duration = Duration::from_micros(500);

/// The next tick `due`, moved by a quarter of the phase error between the tick that
/// took a fresh frame and `PRESENT_MARGIN` after its composition. The error is taken
/// modulo the period, and one step moves at most an eighth of a period, so ticks
/// never bunch up and a game slower or faster than the stream only nudges the clock.
pub(crate) fn phase_corrected(
    due: Instant,
    tick: Instant,
    presented: Instant,
    period: Duration,
) -> Instant {
    let period_ns = period.as_nanos() as i128;
    if period_ns == 0 {
        return due;
    }
    let target = presented + PRESENT_MARGIN;
    let error = if target >= tick {
        (target - tick).as_nanos() as i128
    } else {
        -((tick - target).as_nanos() as i128)
    };
    let wrapped = (error + period_ns / 2).rem_euclid(period_ns) - period_ns / 2;
    let step = (wrapped / 4).clamp(-period_ns / 8, period_ns / 8);
    if step >= 0 {
        due + Duration::from_nanos(step as u64)
    } else {
        due.checked_sub(Duration::from_nanos((-step) as u64))
            .unwrap_or(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream clock out of phase with a 120 Hz composition settles just after each
    /// composition, whether the frames waited for the tick or arrived after it.
    #[test]
    fn capture_clock_settles_just_after_composition() {
        let period = Duration::from_micros(8_333);
        let start = Instant::now();
        for offset in [100, 1_500, 4_000, 6_500, 8_200] {
            // Compositions at start + k·period + offset µs.
            let composed = |k: u32| start + period * k + Duration::from_micros(offset);
            let mut due = start + period;
            let mut lag = Duration::ZERO;
            for _ in 0..60 {
                let tick = due;
                due += period;
                // The newest composition at or before the tick, else the frame comes in
                // the retry window after it.
                let k = (0..200).rev().find(|&k| composed(k) <= tick).unwrap();
                let presented = if tick - composed(k) > Duration::from_millis(2)
                    && composed(k + 1) - tick < Duration::from_millis(2)
                {
                    composed(k + 1)
                } else {
                    composed(k)
                };
                lag = tick.saturating_duration_since(presented);
                due = phase_corrected(due, tick, presented, period);
            }
            assert!(
                lag <= PRESENT_MARGIN + Duration::from_micros(200),
                "composition at +{offset} µs: the tick still waits {lag:?}"
            );
        }
    }

    #[test]
    fn one_phase_step_moves_a_quarter_of_the_nearest_phase_error() {
        let period = Duration::from_micros(8_333);
        let tick = Instant::now() + period;
        let due = tick + period;
        // Composed 4 ms before the tick: move earlier by a quarter of 3.5 ms.
        let earlier = phase_corrected(due, tick, tick - Duration::from_millis(4), period);
        assert_eq!(due - earlier, Duration::from_micros(875));
        // Composed 6 ms before is nearer the next composition, 2.3 ms after the tick.
        let wrapped = phase_corrected(due, tick, tick - Duration::from_millis(6), period);
        assert!(wrapped > due && wrapped - due <= period / 8);
        // Composed 0.3 ms after the tick, caught by a retry: move a little later.
        let later = phase_corrected(due, tick, tick + Duration::from_micros(300), period);
        assert_eq!(later - due, Duration::from_micros(200));
        // On target: no change.
        assert_eq!(
            phase_corrected(due, tick, tick - PRESENT_MARGIN, period),
            due
        );
    }
}
