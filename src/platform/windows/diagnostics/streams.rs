//! What the timelines of an archive say before anyone opens them. A television once took
//! every frame of its streams and put a quarter of them on the screen; the host knew it from
//! the client's reports, and the answer lay in `timelines/` second by second, for whoever
//! thought to look. The manifest now names such streams in its notes.
use super::sources::Item;
use serde::Deserialize;

// The rule of `shownShort` in ui/src/widgets/session/clientHealth.ts, which the panel shows
// as a verdict of the session. Keep the two in step.
/// The first seconds of a stream are its start.
const SETTLING: f64 = 10.;
/// The seconds with decoder reports a stream needs for a finding.
const ENOUGH: u32 = 5;
/// A still desktop is a few frames a second, and a few of a few is no finding.
const SENT_ENOUGH: f64 = 20.;
/// The decoder puts out too little below this share of the frames sent.
const SHOWN_SHORT: f64 = 0.6;

/// The first line of a timeline (see `host::stream_timeline`).
#[derive(Deserialize)]
struct Header {
    started_unix_ms: u64,
    device: String,
    width: u32,
    height: u32,
    fps: u32,
}

#[derive(Deserialize)]
struct Second {
    t: f64,
    send_fps: f64,
    client: Option<Client>,
}

#[derive(Deserialize)]
struct Client {
    interval_ms: u32,
    expected: u64,
    lost: u64,
    queue_drops: Option<u32>,
    decoder_drops: Option<u32>,
    decoded: Option<u32>,
}

/// A stream whose client's decoder put out far fewer frames than the host sent it, while the
/// network lost next to none and the client discarded next to none: the frames went into
/// the decoder and did not come out.
#[derive(Debug, PartialEq)]
pub(super) struct Short {
    /// The timeline's name in the archive.
    pub file: String,
    pub started_unix_ms: u64,
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Frames a second the decoder put out, and the host sent.
    pub shown: f64,
    pub sent: f64,
}

/// Such streams among the timelines of an archive, the newest first.
pub(super) fn short_streams(items: &[Item]) -> Vec<Short> {
    let mut found: Vec<Short> = items
        .iter()
        .filter(|item| item.name.starts_with("timelines/"))
        .filter_map(|item| short(&item.name, &item.data))
        .collect();
    found.sort_by_key(|stream| std::cmp::Reverse(stream.started_unix_ms));
    found
}

fn short(file: &str, timeline: &[u8]) -> Option<Short> {
    let mut lines = std::str::from_utf8(timeline).ok()?.lines();
    let header: Header = serde_json::from_str(lines.next()?).ok()?;
    let (mut seconds, mut time, mut shown, mut sent, mut dropped) = (0u32, 0., 0., 0., 0.);
    let (mut expected, mut lost) = (0u64, 0u64);
    for second in lines.filter_map(|line| serde_json::from_str::<Second>(line).ok()) {
        let Some(client) = second.client.filter(|_| second.t > SETTLING) else {
            continue;
        };
        let Some(decoded) = client.decoded.filter(|_| client.interval_ms > 0) else {
            continue;
        };
        seconds += 1;
        time += f64::from(client.interval_ms) / 1000.;
        shown += f64::from(decoded);
        sent += second.send_fps;
        dropped += f64::from(client.queue_drops.unwrap_or(0))
            + f64::from(client.decoder_drops.unwrap_or(0));
        expected += client.expected;
        lost += client.lost;
    }
    if seconds < ENOUGH {
        return None;
    }
    let (shown_rate, sent_rate) = (shown / time, sent / f64::from(seconds));
    let lossy = expected > 0 && lost as f64 / expected as f64 >= 0.01;
    let short = sent_rate >= SENT_ENOUGH && shown_rate < SHOWN_SHORT * sent_rate;
    (short && !lossy && dropped <= 0.05 * sent).then(|| Short {
        file: file.to_owned(),
        started_unix_ms: header.started_unix_ms,
        device: header.device,
        width: header.width,
        height: header.height,
        fps: header.fps,
        shown: shown_rate,
        sent: sent_rate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{SessionSummary, stream_timeline};
    use rustyshine_protocol::seam::{ClientSample, TimelinePoint};
    use std::time::{Duration, UNIX_EPOCH};

    /// A timeline written by the host itself, so a field it renames fails here: `sent`
    /// frames a second sent, `decoded` of them put out by the client's decoder.
    fn timeline(
        started: u64,
        seconds: u32,
        decoded: u32,
        drops: u32,
        lost: u64,
        sent: f64,
    ) -> Vec<u8> {
        let summary = SessionSummary {
            client: "0A1B2C3D4E5F6789".into(),
            application: "Desktop".into(),
            width: 1280,
            height: 720,
            fps: 60,
            ..Default::default()
        };
        let points: Vec<TimelinePoint> = (1..=seconds)
            .map(|t| TimelinePoint {
                t: f64::from(t),
                send_fps: sent,
                update_fps: sent,
                video_mbps: 3.5,
                p95_ms: Some(9.),
                present_lag_p95_ms: None,
                client: Some(ClientSample {
                    reports: 2,
                    interval_ms: 1000,
                    expected: 6000,
                    lost,
                    queue_drops: Some(0),
                    decoded: Some(decoded),
                    decoder_drops: Some(drops),
                    ..Default::default()
                }),
            })
            .collect();
        stream_timeline::render(
            &summary,
            &points,
            UNIX_EPOCH + Duration::from_millis(started),
        )
        .unwrap()
    }

    fn item(name: &str, data: Vec<u8>) -> Item {
        Item {
            name: name.to_owned(),
            data,
            modified: None,
        }
    }

    #[test]
    fn a_decoder_that_holds_frames_back_is_found_in_its_timeline() {
        // The television of the report: 15 of 60 for a whole session, nothing lost.
        let found = short(
            "timelines/owner/stream-a-1.jsonl",
            &timeline(1_000, 120, 15, 0, 0, 60.),
        )
        .expect("a quarter of the frames is a finding");
        assert_eq!((found.shown.round(), found.sent.round()), (15., 60.));
        assert_eq!(
            (found.device.as_str(), found.width, found.height, found.fps),
            ("0a1b2c3d4e5f", 1280, 720, 60)
        );
        // Every frame put out is no finding, nor are frames the client discarded itself
        // (that is the panel's other verdict), nor frames a lossy network took.
        assert_eq!(short("x", &timeline(1, 120, 60, 0, 0, 60.)), None);
        assert_eq!(short("x", &timeline(1, 120, 15, 45, 0, 60.)), None);
        assert_eq!(short("x", &timeline(1, 120, 15, 0, 300, 60.)), None);
        // A still desktop is a few frames a second.
        assert_eq!(short("x", &timeline(1, 120, 2, 0, 0, 5.)), None);
        // The start of a stream is not judged, and a few seconds prove nothing.
        assert_eq!(short("x", &timeline(1, 14, 15, 0, 0, 60.)), None);
        assert_eq!(short("x", b"not a timeline"), None);
    }

    #[test]
    fn only_timelines_are_read_and_the_newest_stream_comes_first() {
        let items = [
            item(
                "timelines/owner/stream-a-1.jsonl",
                timeline(1_000, 60, 15, 0, 0, 60.),
            ),
            item(
                "timelines/network/stream-a-3.jsonl",
                timeline(3_000, 60, 14, 0, 0, 60.),
            ),
            item(
                "timelines/owner/stream-a-2.jsonl",
                timeline(2_000, 60, 60, 0, 0, 60.),
            ),
            item(
                "client-reports/owner/client-a-4.jsonl",
                timeline(4_000, 60, 15, 0, 0, 60.),
            ),
        ];
        let found = short_streams(&items);
        let files: Vec<_> = found.iter().map(|stream| stream.file.as_str()).collect();
        assert_eq!(
            files,
            [
                "timelines/network/stream-a-3.jsonl",
                "timelines/owner/stream-a-1.jsonl"
            ]
        );
    }
}
