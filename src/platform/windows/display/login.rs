//! The stream's monitor on the Windows sign-in and lock screens. The worker of these
//! screens runs as SYSTEM and cannot keep the owner's display journal, so it hands
//! the layout to the stream before the monitor appears.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use crate::platform::windows::{capture::gdi, service};

fn check_login_console() -> Result<()> {
    require_local_console()?;
    service::require_login_desktop()
}

fn needs_monitor(current: (u32, u32), requested: (u32, u32)) -> bool {
    current.0 < requested.0 || current.1 < requested.1
}

// A lock screen that has held the console this long is not part of a session switch.
const LOCK_SCREEN_SETTLE: Duration = Duration::from_secs(15);

/// The lock screen of a session that keeps the console. Signing in on the screen of
/// a console session without a user moves the console to the user's session.
fn keeps_console(session: &SessionAttachment) -> bool {
    session.signed_in
        && session
            .attached_for
            .is_some_and(|attached| attached >= LOCK_SCREEN_SETTLE)
}

/// Whether a stream without a monitor may get one on this screen. Never in a session
/// that Windows is still attaching. On a screen that the console leaves at sign-in
/// unless the owner turned it off: there the monitor is present while Windows moves
/// the console.
fn may_appear(session: &SessionAttachment, before_sign_in: bool) -> bool {
    session.settled() && (before_sign_in || keeps_console(session))
}

fn wait_for<T>(deadline: Instant, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    loop {
        check_login_console()?;
        match f() {
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(80)),
            result => return result,
        }
    }
}

/// The layout to restore after the stream, if this screen should get the stream's
/// monitor: it is smaller than the stream and shows a single display.
/// `before_sign_in` allows the monitor on a screen that the console leaves at sign-in.
pub(in crate::platform::windows) fn sign_in_monitor_wanted(
    client: uuid::Uuid,
    s: &VideoStreamContext,
    before_sign_in: bool,
) -> Result<Option<Journal>> {
    check_login_console()?;
    let bounds = gdi::primary_bounds()?;
    // The secure desktop cannot be captured in HDR10, so its stream gets no monitor here.
    if s.video_format == rustyshine_protocol::seam::VideoFormat::HevcMain10
        || !needs_monitor(
            (bounds.right.try_into()?, bounds.bottom.try_into()?),
            (s.width, s.height),
        )
        || !may_appear(&session_attachment()?, before_sign_in)
    {
        return Ok(None);
    }
    video::validate_stream_mode(s)?;
    // Keep the original output active so that the monitor's departure returns the
    // previous primary. Never reorder a multi-monitor physical layout at Winlogon.
    let deadline = Instant::now() + Duration::from_secs(3);
    ensure!(
        wait_for(deadline, Topology::read)?.path_count <= 1,
        "A multi-display layout is saved"
    );
    check_login_console()?;
    Journal::capture_rustyshine(client).map(Some)
}

/// The monitor shows the sign-in screen in the stream's mode.
fn shown(target: Target, s: &VideoStreamContext) -> Result<()> {
    let name = virtual_name(target)?;
    let current =
        mode(&name, ENUM_CURRENT_SETTINGS).context("The sign-in screen is unavailable")?;
    let origin = unsafe { current.Anonymous1.Anonymous2.dmPosition };
    let bounds = gdi::primary_bounds()?;
    let requested = (s.width, s.height);
    ensure!(
        origin.x == 0
            && origin.y == 0
            && (current.dmPelsWidth, current.dmPelsHeight) == requested
            && (bounds.right as u32, bounds.bottom as u32) == requested,
        "Windows has not applied the sign-in screen resolution yet"
    );
    Ok(())
}

/// Put the sign-in screen on the stream's monitor. A monitor that already shows it,
/// one the stream brought from another desktop, is left as it is.
pub(in crate::platform::windows) fn show_sign_in_monitor(
    target: Target,
    s: &VideoStreamContext,
) -> Result<()> {
    check_login_console()?;
    if shown(target, s).is_ok() {
        return Ok(());
    }
    // Windows applies its saved layout to a session it attaches, and the monitor may
    // no longer be the primary display. The layout is set again only once Windows
    // has finished: a screen that goes away meanwhile, as during an unlock, ends the wait.
    let settle = Instant::now() + Duration::from_secs(4);
    wait_for(settle, || {
        ensure!(
            session_attachment()?.settled(),
            "Windows is still moving the console"
        );
        Ok(())
    })?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let name = wait_for(deadline, || Topology::activate(target, check_login_console))?;
    wait_for(deadline, || set_mode(&name, s, check_login_console))?;
    let layout = Topology::read()?;
    ensure!(layout.path_count <= 2, "The display layout changed");
    let current =
        mode(&name, ENUM_CURRENT_SETTINGS).context("The sign-in screen mode is unavailable")?;
    let origin = unsafe { current.Anonymous1.Anonymous2.dmPosition };
    if origin.x != 0 || origin.y != 0 {
        layout.prioritize(target, false, check_login_console)?;
    }
    wait_for(deadline, || shown(target, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(signed_in: bool, attached: Option<u64>) -> SessionAttachment {
        SessionAttachment {
            signed_in,
            attached_for: attached.map(Duration::from_secs),
        }
    }

    #[test]
    fn small_login_sources_request_a_native_monitor() {
        for src in [(640, 480), (1024, 768), (2560, 1440)] {
            assert!(needs_monitor(src, (2560, 1600)));
        }
        assert!(!needs_monitor((2560, 1600), (2560, 1600)));
        assert!(!needs_monitor((2560, 1440), (1920, 1080)));
    }

    #[test]
    fn only_a_settled_lock_screen_of_a_signed_in_session_keeps_the_console() {
        assert!(keeps_console(&session(true, Some(3600))));
        assert!(keeps_console(&session(true, Some(15))));
        // The sign-in screen of a console session without a user: signing in moves
        // the console to the user's own session.
        assert!(!keeps_console(&session(false, Some(3600))));
        // A session that Windows has just attached and is still unlocking.
        assert!(!keeps_console(&session(true, Some(1))));
        assert!(!keeps_console(&session(true, None)));
    }

    #[test]
    fn a_monitor_never_appears_in_a_session_windows_is_still_attaching() {
        for before_sign_in in [false, true] {
            assert!(!may_appear(&session(true, Some(1)), before_sign_in));
            assert!(!may_appear(&session(false, Some(1)), before_sign_in));
            assert!(may_appear(&session(true, Some(3600)), before_sign_in));
        }
        // The sign-in screen that the console leaves: only when the owner chose so.
        assert!(!may_appear(&session(false, Some(3600)), false));
        assert!(may_appear(&session(false, Some(3600)), true));
        // A lock screen a few seconds after the session came to the console.
        assert!(!may_appear(&session(true, Some(5)), false));
        assert!(may_appear(&session(true, Some(5)), true));
    }

    #[test]
    fn an_ordinary_session_has_no_sign_in_screen() {
        let stream = VideoStreamContext::default();
        assert!(sign_in_monitor_wanted(uuid::Uuid::nil(), &stream, true).is_err());
    }
}
