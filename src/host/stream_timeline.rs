//! The record of a stream second by second, kept when it ends next to the session reports of
//! the devices: the diagnostics archive takes both. A freeze the owner remembers can then be
//! found in what the host sent and what the client said at that second, without matching two
//! logs by hand.
use super::{SessionSummary, client_reports};
use anyhow::Result;
use rustyshine_protocol::seam::{TimelinePoint, VideoFormat};
use serde::Serialize;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const PREFIX: &str = "stream-";
/// The points the panel's chart gets: the last ten minutes.
pub(crate) const PANEL_POINTS: usize = 600;

/// Whether a file name is a timeline this module writes: `stream-<device>-<time>.jsonl`.
/// The diagnostics archive of Windows looks for them.
#[cfg(any(windows, test))]
pub(crate) fn is_timeline(name: &str) -> bool {
    client_reports::is_named(PREFIX, name)
}

/// The first line of the file: which stream this was.
#[derive(Serialize)]
struct Header<'a> {
    r#type: &'static str,
    schema_version: u32,
    host_version: &'static str,
    started_unix_ms: u128,
    device: String,
    application: &'a str,
    screen: &'a str,
    width: u32,
    height: u32,
    fps: u32,
    codec: VideoFormat,
    bitrate_kbps: usize,
    metric_definitions: [(&'static str, &'static str); 6],
}

/// Every following line: one second.
#[derive(Serialize)]
struct Second<'a> {
    r#type: &'static str,
    #[serde(flatten)]
    point: &'a TimelinePoint,
}

/// The file's lines for a stream that started at `started`.
pub(crate) fn render(
    summary: &SessionSummary,
    points: &[TimelinePoint],
    started: SystemTime,
) -> Result<Vec<u8>> {
    let header = Header {
        r#type: "header",
        schema_version: 1,
        host_version: concat!(env!("CARGO_PKG_VERSION"), "+", env!("RUSTYSHINE_COMMIT")),
        started_unix_ms: started
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        device: client_reports::device_label(&summary.client),
        application: &summary.application,
        screen: &summary.screen,
        width: summary.width,
        height: summary.height,
        fps: summary.fps,
        codec: summary.codec,
        // The summary keeps bits per second, as the encoder takes them.
        bitrate_kbps: summary.bitrate / 1000,
        metric_definitions: [
            (
                "t",
                "Seconds since the stream started, at the end of the second.",
            ),
            (
                "p95_ms",
                "Capture timestamp to the frame's last datagram sent, 95th percentile.",
            ),
            (
                "present_lag_p95_ms",
                "Desktop composition to capture, 95th percentile. Desktop Duplication only.",
            ),
            (
                "client",
                "The client's network reports within the second; only Rustylight sends them.",
            ),
            (
                "client.queue_drops",
                "Frames the client stream dropped before its decoder. Rustylight 1.7 and later.",
            ),
            (
                "client.decoded",
                "Frames the client's decoder produced and discarded, and the 95th percentile of its decode time, when the client reports them.",
            ),
        ],
    };
    let mut out = Vec::with_capacity(1024 + points.len() * 200);
    serde_json::to_writer(&mut out, &header)?;
    out.push(b'\n');
    for point in points {
        let second = Second {
            r#type: "second",
            point,
        };
        serde_json::to_writer(&mut out, &second)?;
        out.push(b'\n');
    }
    Ok(out)
}

/// Keep the timeline of a stream that ended. Returns the file name.
pub(crate) fn save(
    dir: &Path,
    summary: &SessionSummary,
    points: &[TimelinePoint],
    started: SystemTime,
) -> Result<String> {
    client_reports::keep(
        dir,
        PREFIX,
        &summary.client,
        &render(summary, points, started)?,
        SystemTime::now(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustyshine_protocol::seam::ClientSample;
    use std::time::Duration;

    fn point(t: f64, client: Option<ClientSample>) -> TimelinePoint {
        TimelinePoint {
            t,
            send_fps: 120.,
            update_fps: 118.,
            video_mbps: 40.,
            p95_ms: Some(9.5),
            present_lag_p95_ms: None,
            client,
        }
    }

    #[test]
    fn a_timeline_is_a_header_and_one_line_a_second() -> Result<()> {
        let summary = SessionSummary {
            client: "74C5DEC080EBFCAD".into(),
            application: "Desktop".into(),
            width: 2560,
            height: 1440,
            fps: 120,
            bitrate: 74_000_000,
            ..Default::default()
        };
        let client = ClientSample {
            reports: 2,
            decoded: Some(119),
            decode_p95_ms: Some(6.5),
            ..Default::default()
        };
        let started = UNIX_EPOCH + Duration::from_millis(1_796_747_346_070);
        let text = String::from_utf8(render(
            &summary,
            &[point(1.0, None), point(2.0, Some(client))],
            started,
        )?)?;
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["type"], "header");
        assert_eq!(lines[0]["device"], "74c5dec080eb");
        assert_eq!(lines[0]["started_unix_ms"], 1_796_747_346_070u64);
        assert_eq!(lines[0]["width"], 2560);
        assert_eq!(lines[0]["bitrate_kbps"], 74_000);
        assert_eq!(lines[1]["type"], "second");
        assert_eq!(lines[1]["t"], 1.0);
        assert!(lines[1]["client"].is_null());
        assert_eq!(lines[2]["client"]["decoded"], 119);
        assert_eq!(lines[2]["client"]["decode_p95_ms"], 6.5);
        Ok(())
    }

    #[test]
    fn timelines_are_kept_beside_the_session_reports_under_their_own_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let summary = SessionSummary {
            client: "74c5dec080ebfcad".into(),
            ..Default::default()
        };
        let name = save(dir.path(), &summary, &[point(1.0, None)], UNIX_EPOCH)?;
        assert!(is_timeline(&name), "{name}");
        assert!(name.starts_with("stream-74c5dec080eb-"));
        assert!(!client_reports::is_report(&name));
        assert!(!is_timeline("client-74c5dec080eb-1.jsonl"));
        Ok(())
    }
}
