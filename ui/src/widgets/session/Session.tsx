import { tr, language, diagnostic } from "../../shared/i18n";
import "./session.css";
import {
  amfQualities,
  amfQualityLabel,
  amfVbaqLabel,
  nv12Paths,
  nvencNv12Label,
} from "../../entities/host/encoding";
import type { HostState } from "../../entities/host/model";
import { Icon } from "../../shared/ui/Icon";
import { discarded, lossPercent, perSecond, verdicts } from "./clientHealth";
import { StreamTimeline, useTimeline } from "./StreamTimeline";
const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });
// Negotiated Rustylight extension bits from protocol/src/extensions.rs.
const extensions = [
  [1 << 0, "Адаптивный битрейт", "adaptive_bitrate"],
  [1 << 1, "Общий буфер обмена", "clipboard"],
  [1 << 2, "Замер задержки", "latency_probe"],
  [1 << 3, "Перенос сеанса между устройствами", "session_takeover"],
  [1 << 4, "Выбор экрана из клиента", "display_select"],
  [1 << 5, "Микрофон клиента", "microphone_output"],
  [1 << 6, "Передача файлов", "clipboard"],
  [1 << 7, "Перезагрузка ПК из клиента", "remote_restart"],
] as const;
export function Session({ state }: { state: HostState }) {
  const s = state.session;
  const points = useTimeline(s.active);
  if (!s.application) return null;
  const mbps = (v: number) => number.format(v / 1e6) + tr(" Мбит/с");
  const ms = (v: number | null) => v === null ? "—" : number.format(v) + tr(" мс");
  const source = (value: string, field: string) => s.profile_overrides?.includes(field)
    ? `${value} · ${tr("из профиля устройства")}`
    : value;
  const encoder = s.windows_encoder === "auto" ? tr("Авто") : s.windows_encoder;
  const nv12Label = (value: string) => tr(nv12Paths.find(([id]) => id === value)?.[1] ?? value);
  const usesNvenc = s.encoder === "NVENC" || !!s.nvenc_input;
  const rows: string[][] = [
    ["Устройство", state.profiles[s.client]?.name || s.client],
    ["Приложение", s.application],
    ["Экран", diagnostic(s.screen)],
    ["Запрос Moonlight", s.width + "×" + s.height + " · " + s.fps + " FPS"],
    ["Кодировщик", s.windows_encoder === s.encoder ? source(s.encoder, "windows_encoder") : s.encoder],
    ["Видео", s.codec + " · " + mbps(s.bitrate)],
    ["Запрошенный битрейт", mbps(s.requested_bitrate)],
    [
      "Лимит хоста",
      s.bitrate_limit_mbps
        ? mbps(s.bitrate_limit_mbps * 1e6)
        : tr("Без лимита"),
    ],
    ["Настройка FEC", s.fec_percent + "%"],
  ];
  if (s.startup) {
    // From the launch request to the first frame that left for the client, and where
    // the time went: a slow start is the screen being prepared far more often than the network.
    const seconds = (value: number) => number.format(value / 1000) + tr(" с");
    const parts = [
      tr("экран и захват") + " " + seconds(s.startup.capture_ms),
      tr("первый кадр") + " " + seconds(s.startup.first_frame_ms),
    ];
    if (s.startup.negotiation_ms != null)
      parts.unshift(tr("согласование") + " " + seconds(s.startup.negotiation_ms));
    rows.push(["До первого кадра", seconds(s.startup.total_ms) + " · " + parts.join(" · ")]);
  }
  if (encoder && s.windows_encoder !== s.encoder) {
    rows.push(["Настройка кодировщика", source(encoder, "windows_encoder")]);
  }
  if (usesNvenc && s.nvenc_preset != null) {
    rows.push(["Пресет производительности", source(`P${s.nvenc_preset}`, "nvenc")]);
  }
  if (s.nvenc_input) rows.push(["Текущий формат входа NVENC", s.nvenc_input]);
  if (s.nvenc_nv12_actual) {
    const actual = nv12Label(s.nvenc_nv12_actual);
    rows.push([nvencNv12Label, s.nvenc_nv12_actual === s.nvenc_nv12 ? source(actual, "nvenc_nv12") : actual]);
  }
  if (usesNvenc && s.nvenc_nv12 && s.nvenc_nv12 !== s.nvenc_nv12_actual) {
    rows.push(["Настройка подготовки NV12", source(nv12Label(s.nvenc_nv12), "nvenc_nv12")]);
  }
  if (s.encoder === "AMF") {
    const driver = tr("Как решит драйвер");
    const quality = amfQualities.find(([id]) => id === s.amf?.quality)?.[1];
    const vbaq = s.amf?.vbaq;
    rows.push(
      [amfQualityLabel, source(quality ? tr(quality) : driver, "amf")],
      [
        amfVbaqLabel,
        source(vbaq == null ? driver : tr(vbaq ? "Включено" : "Выключено"), "amf"),
      ],
    );
  }
  if (s.extensions != null) {
    const mask = s.extensions;
    const active = extensions.filter(([bit]) => (mask & bit) !== 0)
      .map(([, name, field]) => source(tr(name), field));
    rows.push(["Расширения", active.join(", ") || tr("Не согласованы")]);
  }
  const latency: string[][] = [];
  const network: string[][] = [];
  const client: string[][] = [];
  const audio: string[][] = [];
  if (s.metrics) {
    rows.push(
      ["Отправка", number.format(s.metrics.send_fps) + tr(" кадров/с")],
      [
        "Обновление экрана",
        number.format(s.metrics.update_fps) + tr(" кадров/с"),
      ],
    );
    if (s.metrics.present_lag_p95_ms != null)
      latency.push([
        "Композиция → захват, p50 / p95",
        ms(s.metrics.present_lag_p50_ms) + " / " + ms(s.metrics.present_lag_p95_ms),
      ]);
    latency.push(
      ["Метка источника → UDP, p95", ms(s.metrics.p95_ms)],
      ["Метка источника → готовый кадр, p95", ms(s.metrics.source_to_ready_p95_ms)],
      ["Готовый кадр → очередь, p95", ms(s.metrics.ready_to_queue_p95_ms)],
      ["Ожидание в очереди, p95", ms(s.metrics.queue_p95_ms)],
      ["Из очереди до первого пакета, p95", ms(s.metrics.dequeue_to_first_send_p95_ms)],
      ["Первый → последний пакет, p95", ms(s.metrics.send_p95_ms)],
    );
    network.push(
      ["Пакеты данных / FEC", number.format(s.metrics.data_packets) + " / " + number.format(s.metrics.parity_packets)],
      ["Фактический FEC", s.metrics.effective_fec_percent == null ? "—" : number.format(s.metrics.effective_fec_percent) + "%"],
      ["Трафик видео с FEC", mbps(s.metrics.video_udp_bps)],
      ["Кадры с ошибкой отправки", number.format(s.metrics.send_errors)],
      ["Пропуски до кодирования", number.format(s.production.skipped_before_encode)],
      ["IDR из-за переполнения", number.format(s.production.backpressure_idr)],
      ["Потери в очереди видео", number.format(s.production.queue_drops)],
      ["Пропуски в ожидании IDR", number.format(s.production.waiting_for_idr + s.metrics.waiting_for_idr)],
    );
  }
  const reported = s.metrics?.client;
  if (reported) {
    client.push(
      ["Потери пакетов", number.format(lossPercent(reported)) + "%"],
      ["RTT / джиттер", ms(reported.rtt_ms) + " / " + ms(reported.jitter_ms)],
      ["Восстановлено FEC за секунду", number.format(reported.fec_recovered)],
      ["Потеряно в сети за секунду", number.format(reported.network_drops)],
    );
    const dropped = discarded(reported);
    if (dropped !== null) client.push(["Выброшено до показа за секунду", number.format(dropped)]);
    const decoded = perSecond(reported.decoded, reported);
    if (decoded !== null) client.push(["Декодировано", number.format(decoded) + tr(" кадров/с")]);
    if (reported.decode_p95_ms !== null)
      client.push(["Декодирование, p95", ms(reported.decode_p95_ms)]);
  }
  if (s.audio_device) audio.push(["Захват звука", s.audio_device]);
  if (s.audio_metrics)
    audio.push(
      [
        "Отброшено звука",
        number.format(s.audio_metrics.discarded_frames / 48) + tr(" мс"),
      ],
      ["Из них при захвате", number.format(s.audio_metrics.capture_discarded_frames / 48) + tr(" мс")],
      [
        "Добавлено тишины",
        number.format(s.audio_metrics.silence_frames / 48) + tr(" мс"),
      ],
    );
  const groups: [string, string[][]][] = [
    ["Видео и кодировщик", rows],
    ["Задержки на хосте", latency],
    ["Сеть и коррекция ошибок", network],
    ["Клиент", client],
    ["Звук", audio],
  ];
  return (
    <section className="block session-detail" aria-labelledby="session-detail-title">
      <h2 id="session-detail-title" className="section-title">
        {tr(s.active ? "Текущий сеанс" : "Последний сеанс")}
      </h2>
      <div className="session-groups">
        {groups
          .filter(([, list]) => list.length)
          .map(([title, list]) => (
            <div key={title} className="session-group">
              <h3>{tr(title)}</h3>
              <dl className="stream-data">
                {list.map(([key, v]) => (
                  <div key={key}>
                    <dt>{tr(key)}</dt>
                    <dd>{v}</dd>
                  </div>
                ))}
              </dl>
            </div>
          ))}
      </div>
      {points.length > 1 && (
        <div className="session-timeline">
          <h3>{tr("Последние 10 минут")}</h3>
          {!s.active && <h4 className="verdict-title">{tr("Итог сеанса")}</h4>}
          {verdicts(points, s.fps, s.active).map((verdict) => (
            <p key={verdict.id} className="notice" data-verdict={verdict.id}>
              <Icon name="gauge" size={18} />
              {tr(verdict.text).replace("{value}", verdict.value ?? "").replace("{usual}", verdict.usual ?? "")}
            </p>
          ))}
          <StreamTimeline points={points} fps={s.fps} active={s.active} />
        </div>
      )}
    </section>
  );
}
