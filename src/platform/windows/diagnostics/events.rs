//! Excerpts of the Windows event logs: what the system recorded about the display
//! drivers, power and Rustyshine itself. An event is kept as the XML Windows renders
//! without a message table, which reads the same on a system in any language.
use anyhow::{Context, Result, bail, ensure};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, GetLastError},
    System::EventLog::{
        EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
        EvtRender, EvtRenderEventXml,
    },
};

/// How far back an excerpt looks.
const HOURS: u64 = 48;
/// The most events an excerpt keeps, newest first.
const EVENTS: usize = 200;
/// The most text an excerpt keeps.
const TEXT: usize = 2 * 1024 * 1024;
/// How long Windows may take to hand over the next events.
const WAIT_MS: u32 = 3000;

pub(super) struct Excerpt {
    /// The name of the excerpt in the archive.
    pub file: &'static str,
    channel: &'static str,
    providers: &'static [&'static str],
    /// Only critical events, errors and warnings.
    problems: bool,
    keep: fn(&str) -> bool,
}

pub(super) const EXCERPTS: [Excerpt; 3] = [
    Excerpt {
        file: "events/system.xml",
        channel: "System",
        // Resets and failures of a display driver, hardware errors, power loss, bug
        // checks, the driver host the virtual display and gamepads run in, and what
        // the service manager says about the services of Rustyshine.
        providers: &[
            "Display",
            "nvlddmkm",
            "amdkmdag",
            "amdwddmg",
            "igfx",
            "Microsoft-Windows-DxgKrnl",
            "Microsoft-Windows-WHEA-Logger",
            "Microsoft-Windows-Kernel-Power",
            "Microsoft-Windows-WER-SystemErrorReporting",
            "Microsoft-Windows-DriverFrameworks-UserMode",
            "Service Control Manager",
        ],
        problems: true,
        keep: about_the_system,
    },
    Excerpt {
        file: "events/application.xml",
        channel: "Application",
        // Crashes and hangs Windows recorded. Its error reports are informational events.
        providers: &[
            "Application Error",
            "Application Hang",
            "Windows Error Reporting",
        ],
        problems: false,
        keep: about_streaming,
    },
    Excerpt {
        file: "events/rustyshine.xml",
        channel: "Application",
        // What the services reported themselves. It is in their logs too, but those
        // are read only with administrator rights. On its own, so that a day of
        // warnings does not push a crash out of the excerpt above.
        providers: &["Rustyshine"],
        problems: false,
        keep: |_| true,
    },
];

/// The service manager reports on every service of the computer: only ours matter.
fn about_the_system(xml: &str) -> bool {
    !xml.contains("Service Control Manager") || xml.to_lowercase().contains("rustyshine")
}

/// A crash is kept when it names Rustyshine, the desktop compositor or a module of
/// a display driver. What else crashed on the computer stays out of the archive.
fn about_streaming(xml: &str) -> bool {
    const NAMES: [&str; 12] = [
        "rustyshine",
        "dwm.exe",
        "amdkmdag",
        "amdwddmg",
        "atikmdag",
        "atidxx",
        "amdxx",
        "amfrt",
        "nvlddmkm",
        "nvwgf2",
        "nvenc",
        "igd10",
    ];
    let xml = xml.to_lowercase();
    NAMES.iter().any(|name| xml.contains(name))
}

struct Handle(EVT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: The handle came from the event log API and is closed once, here.
        unsafe { EvtClose(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn last_error(what: &str) -> anyhow::Error {
    anyhow::Error::from(std::io::Error::last_os_error()).context(what.to_owned())
}

impl Excerpt {
    fn query(&self) -> String {
        let providers = self
            .providers
            .iter()
            .map(|name| format!("@Name='{name}'"))
            .collect::<Vec<_>>()
            .join(" or ");
        let level = if self.problems {
            " and (Level=1 or Level=2 or Level=3)"
        } else {
            ""
        };
        format!(
            "*[System[Provider[{providers}]{level} and TimeCreated[timediff(@SystemTime) <= {}]]]",
            HOURS * 3_600_000
        )
    }

    /// The matching events of the last hours as one XML document, newest first.
    pub(super) fn read(&self) -> Result<String> {
        let (channel, query) = (wide(self.channel), wide(&self.query()));
        // SAFETY: Both strings end with a zero and live through the call. A session
        // of zero is this computer.
        let results = unsafe {
            EvtQuery(
                0,
                channel.as_ptr(),
                query.as_ptr(),
                EvtQueryChannelPath | EvtQueryReverseDirection,
            )
        };
        if results == 0 {
            return Err(last_error(&format!("Event log {}", self.channel)));
        }
        let results = Handle(results);
        let mut text = String::new();
        let mut kept = 0;
        'log: loop {
            let mut batch = [0 as EVT_HANDLE; 16];
            let mut returned = 0;
            // SAFETY: Windows writes at most `batch.len()` handles and their count.
            let more = unsafe {
                EvtNext(
                    results.0,
                    batch.len() as u32,
                    batch.as_mut_ptr(),
                    WAIT_MS,
                    0,
                    &mut returned,
                )
            };
            if more == 0 {
                // SAFETY: Reads the error of the call above on this thread.
                let code = unsafe { GetLastError() };
                ensure!(
                    code == ERROR_NO_MORE_ITEMS,
                    "Event log {}: code {code}",
                    self.channel
                );
                break;
            }
            // Own every handle before reading any, so an early exit closes them all.
            let batch: Vec<Handle> = batch[..returned as usize]
                .iter()
                .map(|&event| Handle(event))
                .collect();
            for event in &batch {
                let xml = render(event).with_context(|| format!("Event {}", self.channel))?;
                if (self.keep)(&xml) {
                    text.push_str(&xml);
                    text.push('\n');
                    kept += 1;
                    if kept == EVENTS || text.len() >= TEXT {
                        break 'log;
                    }
                }
            }
        }
        Ok(format!(
            "<!-- {}: {kept} events of the last {HOURS} hours, newest first -->\n<Events>\n{text}</Events>\n",
            self.channel
        ))
    }
}

/// One event as XML: its system fields and the data its provider attached.
fn render(event: &Handle) -> Result<String> {
    let (mut used, mut properties) = (0, 0);
    // SAFETY: Without a buffer the call only reports how many bytes it needs.
    let fits = unsafe {
        EvtRender(
            0,
            event.0,
            EvtRenderEventXml,
            0,
            null_mut(),
            &mut used,
            &mut properties,
        )
    };
    // SAFETY: Reads the error of the call above on this thread.
    if fits == 0 && unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
        bail!(last_error("Event size"));
    }
    ensure!(
        used as usize <= TEXT,
        "The event is longer than {TEXT} bytes"
    );
    let mut buffer = vec![0u16; (used as usize).div_ceil(2)];
    // SAFETY: The buffer holds the bytes its size says, and Windows writes UTF-16
    // text that ends with a zero into it.
    let rendered = unsafe {
        EvtRender(
            0,
            event.0,
            EvtRenderEventXml,
            (buffer.len() * 2) as u32,
            buffer.as_mut_ptr().cast(),
            &mut used,
            &mut properties,
        )
    };
    if rendered == 0 {
        return Err(last_error("Event text"));
    }
    let length = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..length]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows parses the queries: a mistake in one would leave the excerpt out of
    /// every archive. The logs of the test machine decide what the answer holds.
    #[test]
    fn windows_accepts_the_queries() -> Result<()> {
        for excerpt in &EXCERPTS {
            let text = excerpt.read()?;
            assert!(
                text.starts_with(&format!("<!-- {}: ", excerpt.channel)),
                "{text}"
            );
            assert!(text.ends_with("</Events>\n"));
            assert!(text.len() < TEXT + 64 * 1024);
        }
        Ok(())
    }

    #[test]
    fn a_wrong_query_is_an_error_and_not_an_empty_excerpt() {
        let broken = Excerpt {
            file: "events/broken.xml",
            channel: "System",
            providers: &["Display' or"],
            problems: true,
            keep: |_| true,
        };
        assert!(broken.read().is_err());
        let missing = Excerpt {
            channel: "Rustyshine-No-Such-Channel",
            providers: &["Display"],
            ..broken
        };
        assert!(missing.read().is_err());
    }

    #[test]
    fn only_events_about_streaming_are_kept() {
        let reset = "<Event><System><Provider Name='Display'/><EventID>4101</EventID></System>\
                     <EventData><Data>amdwddmg</Data></EventData></Event>";
        assert!(about_the_system(reset));
        let ours = "<Event><System><Provider Name='Service Control Manager'/></System>\
                    <EventData><Data Name='param1'>RustyshineNetwork</Data></EventData></Event>";
        assert!(about_the_system(ours));
        let other = "<Event><System><Provider Name='Service Control Manager'/></System>\
                     <EventData><Data Name='param1'>Print Spooler</Data></EventData></Event>";
        assert!(!about_the_system(other));

        let crash = |module: &str| {
            format!(
                "<Event><System><Provider Name='Application Error'/></System><EventData>\
                 <Data>{module}</Data></EventData></Event>"
            )
        };
        for kept in [
            "Rustyshine.exe",
            "dwm.exe",
            "amdxx64.dll",
            "nvwgf2umx.dll",
            "amfrt64.dll",
        ] {
            assert!(about_streaming(&crash(kept)), "{kept}");
        }
        // `amd64` is in the path of half the programs of a computer.
        for dropped in ["notepad.exe", r"C:\Tools\amd64\editor.exe", "game.exe"] {
            assert!(!about_streaming(&crash(dropped)), "{dropped}");
        }
    }
}
