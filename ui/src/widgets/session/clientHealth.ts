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
