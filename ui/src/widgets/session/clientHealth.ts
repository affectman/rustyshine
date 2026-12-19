import type { MessageId } from "../../shared/i18n";
import type { ClientSample, TimelinePoint } from "../../entities/host/model";

/** A count over the sample's report interval, per second. */
export function perSecond(count: number | null, sample: ClientSample): number | null {
  if (count === null || sample.interval_ms <= 0) return null;
  return (count * 1000) / sample.interval_ms;
}

/** The share of video packets the client never got, in percent. */
export function lossPercent(sample: ClientSample): number {
  return sample.expected > 0 ? (100 * sample.lost) / sample.expected : 0;
}

/** Frames the client discarded before showing them: dropped before its decoder or by it.
    Null when the client does not report its pipeline. */
export function discarded(sample: ClientSample): number | null {
  if (sample.queue_drops === null && sample.decoder_drops === null) return null;
  return (sample.queue_drops ?? 0) + (sample.decoder_drops ?? 0);
}

/** What went wrong in a stream, said in one sentence with what to do. `value` and `usual`
    fill the `{value}` and `{usual}` of the text after it is translated. */
export type Verdict = { id: string; text: MessageId; value?: string; usual?: string };

/** The first seconds of a stream are its start: a keyframe, a bitrate that settles. */
const SETTLING = 10;
const format = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });

/** The screen a stream captures: its refresh rate, when the host knows it, and whether a
    device profile of this host can make the stream set that rate. */
export type Screen = { hz: number | null; adjustable: boolean };

/** The refresh rate in a screen's label, `DISPLAY1 · 2560×1440 · 120 Hz`. The host leaves
    it out when the system reports none; hosts before 1.9 wrote the unit in Russian. */
export function screenRate(label: string): number | null {
  const found = / · (\d+) (?:Hz|Гц)$/.exec(label);
  return found ? Number(found[1]) : null;
}

/** The verdicts of a stream: over its last ten seconds while it runs, over all of it
    (without its start) once it has ended. Each rule says nothing without enough seconds. */
export function verdicts(points: TimelinePoint[], fps: number, live: boolean, screen?: Screen): Verdict[] {
  const seconds = live ? points.slice(-WINDOW) : points.filter((point) => point.t > SETTLING);
  if (seconds.length < ENOUGH) return [];
  const found: Verdict[] = [];
  const samples = seconds.map((point) => point.client).filter((sample): sample is ClientSample => !!sample);

  // The network.
  const expected = samples.reduce((sum, sample) => sum + sample.expected, 0);
  const lost = samples.reduce((sum, sample) => sum + sample.lost, 0);
  if (expected > 0 && lost / expected >= 0.01)
    found.push({
      id: "loss",
      text: "session.network_loses_value_of_video_packets",
      value: format.format((100 * lost) / expected),
    });
  const rtts = samples.map((sample) => sample.rtt_ms).filter((rtt) => rtt > 0).sort((a, b) => a - b);
  if (rtts.length >= ENOUGH) {
    const usual = rtts[Math.floor(rtts.length / 2)];
    const high = rtts[Math.floor(rtts.length * 0.95)];
    if (high > 3 * usual + 15)
      found.push({
        id: "rtt",
        text: "session.network_latency_jumps_up_to_value",
        value: format.format(high),
        usual: format.format(usual),
      });
  }

  // The host.
  if (fps > 0) {
    const short = seconds.filter((point) => point.update_fps >= 0.9 * fps && point.send_fps < 0.9 * fps);
    if (short.length * 10 > seconds.length * 3)
      found.push({
        id: "encoder",
        text: "session.host_cannot_keep_up_with_encoding",
      });
    const period = 1000 / fps;
    const slow = seconds.filter((point) => point.p95_ms !== null && point.p95_ms > 2 * period);
    if (slow.length * 10 > seconds.length * 3)
      found.push({
        id: "latency",
        text: "session.frame_takes_long_from_capture_to",
      });
  }
  if (screen?.hz && unevenRate(seconds, fps, screen.hz))
    found.push({
      id: "rate",
      text: screen.adjustable
        ? "session.screen_refreshes_value_times_let_stream_set_rate"
        : "session.screen_refreshes_value_times_choose_fitting_rate",
      value: String(screen.hz),
      usual: String(fps),
    });

  // The client.
  if (decoderBehind(seconds, fps))
    found.push({
      id: "decoder",
      text: "session.client_cannot_decode_video_in_time",
    });
  const short = shownShort(seconds);
  if (short)
    found.push({
      id: "shown",
      text: "session.client_decoder_puts_out_value_of_usual",
      value: format.format(short.shown),
      usual: format.format(short.sent),
    });
  return found;
}

/** Whether the client's decoder puts out far fewer frames than the host sent it, while the
    network lost next to none and the client discarded next to none: the frames went into
    the decoder and did not come out. A television did this for whole sessions, 15 of 60 a
    second, and nothing but the timeline said so. Gives the two rates, in frames a second. */
export function shownShort(points: TimelinePoint[]): { shown: number; sent: number } | null {
  let seconds = 0;
  let time = 0;
  let shown = 0;
  let sent = 0;
  let dropped = 0;
  let expected = 0;
  let lost = 0;
  for (const point of points) {
    const sample = point.client;
    if (!sample || sample.decoded === null || sample.interval_ms <= 0) continue;
    seconds += 1;
    time += sample.interval_ms / 1000;
    shown += sample.decoded;
    sent += point.send_fps;
    dropped += discarded(sample) ?? 0;
    expected += sample.expected;
    lost += sample.lost;
  }
  if (seconds < ENOUGH) return null;
  const rates = { shown: shown / time, sent: sent / seconds };
  const lossy = expected > 0 && lost / expected >= 0.01;
  // A still desktop is a few frames a second, and a few of a few is no finding.
  const short = rates.sent >= SENT_ENOUGH && rates.shown < SHOWN_SHORT * rates.sent;
  return short && !lossy && dropped <= 0.05 * sent ? rates : null;
}

/** Whether one rate divides the other. A 59.94 Hz mode that Windows reports as 59 still fits
    60 frames a second. */
export function ratesFit(hz: number, fps: number): boolean {
  const ratio = Math.max(hz, fps) / Math.min(hz, fps);
  return Math.abs(ratio - Math.round(ratio)) <= RATE_SLACK;
}

/** Whether the picture moved on a screen whose refresh rate the stream's frame rate does not
    divide. A 75 Hz monitor in a 60 FPS stream loses one refresh in five, so motion stutters
    with nothing lost on the way and nothing late. A still desktop or a film at 24 frames a
    second does not show it, so the rule wants most of the stream's rate in screen updates
    for a third of the seconds. The diagnostics archive has the same rule (`uneven` in
    src/platform/windows/diagnostics/streams.rs): keep the two in step. */
export function unevenRate(points: TimelinePoint[], fps: number, hz: number): boolean {
  if (fps <= 0 || hz <= 0 || ratesFit(hz, fps)) return false;
  const moving = points.filter((point) => point.update_fps >= MOVING * Math.min(fps, hz));
  return points.length >= ENOUGH && moving.length * 10 > points.length * 3;
}

/** How far a ratio of two rates may be from a whole number, and the share of the smaller
    rate in screen updates that counts as a moving picture. */
const RATE_SLACK = 0.03;
const MOVING = 0.8;

/** The decoder puts out too little below this share of the frames sent, and the rule waits
    for a stream of at least this many frames a second. */
const SHOWN_SHORT = 0.6;
const SENT_ENOUGH = 20;

/** The seconds the verdict looks at, and how many of them must carry decoder reports. */
const WINDOW = 10;
const ENOUGH = 5;

/** Whether the last ten seconds show a client that cannot decode the stream in time: it
    discards more than one frame in twenty, or most of its decode times exceed the frame
    period, while the network loses under one packet in a hundred. A lossy network is the
    bitrate controller's business, and frames lost to it are not the decoder's fault. */
export function decoderBehind(points: TimelinePoint[], fps: number): boolean {
  const recent = points
    .slice(-WINDOW)
    .map((point) => point.client)
    .filter((sample): sample is ClientSample => !!sample && sample.decoded !== null);
  if (recent.length < ENOUGH) return false;
  let decoded = 0;
  let dropped = 0;
  let expected = 0;
  let lost = 0;
  let slow = 0;
  for (const sample of recent) {
    decoded += sample.decoded ?? 0;
    dropped += discarded(sample) ?? 0;
    expected += sample.expected;
    lost += sample.lost;
    if (fps > 0 && sample.decode_p95_ms !== null && sample.decode_p95_ms > 1000 / fps) slow += 1;
  }
  const lossy = expected > 0 && lost / expected >= 0.01;
  const dropping = dropped > 0.05 * (decoded + dropped);
  return !lossy && (dropping || slow * 2 > recent.length);
}
