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
export type Verdict = { id: string; text: string; value?: string; usual?: string };

/** The first seconds of a stream are its start: a keyframe, a bitrate that settles. */
const SETTLING = 10;
const format = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });

/** The verdicts of a stream: over its last ten seconds while it runs, over all of it
    (without its start) once it has ended. Each rule says nothing without enough seconds. */
export function verdicts(points: TimelinePoint[], fps: number, live: boolean): Verdict[] {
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
      text: "Сеть теряет {value} % пакетов видео. Подключите устройство кабелем или выберите для него пресет «Wi‑Fi».",
      value: format.format((100 * lost) / expected),
    });
  const rtts = samples.map((sample) => sample.rtt_ms).filter((rtt) => rtt > 0).sort((a, b) => a - b);
  if (rtts.length >= ENOUGH) {
    const usual = rtts[Math.floor(rtts.length / 2)];
    const high = rtts[Math.floor(rtts.length * 0.95)];
    if (high > 3 * usual + 15)
      found.push({
        id: "rtt",
        text: "Задержка сети скачет: до {value} мс при обычных {usual} мс. Так бывает на Wi‑Fi с помехами и у устройств, которые экономят энергию радио.",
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
        text: "Хост не успевает кодировать: экран обновлялся чаще, чем уходили кадры. Выберите пресет «Игры» или ограничьте частоту кадров игры.",
      });
    const period = 1000 / fps;
    const slow = seconds.filter((point) => point.p95_ms !== null && point.p95_ms > 2 * period);
    if (slow.length * 10 > seconds.length * 3)
      found.push({
        id: "latency",
        text: "Кадр долго идёт от захвата до сети: дольше двух кадров. Видеокарта, скорее всего, занята игрой — ограничьте её частоту кадров.",
      });
  }

  // The client.
  if (decoderBehind(seconds, fps))
    found.push({
      id: "decoder",
      text: "Клиент не успевает декодировать видео: он выбрасывает кадры, хотя сеть почти ничего не теряет. Снизьте частоту кадров или разрешение в профиле этого устройства.",
    });
  return found;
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
