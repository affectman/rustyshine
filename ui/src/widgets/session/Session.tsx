import { tr, language, diagnostic, type MessageId } from "../../shared/i18n";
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
import { discarded, lossPercent, perSecond, screenRate, verdicts } from "./clientHealth";
import { StreamTimeline, useTimeline } from "./StreamTimeline";
const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });
// Negotiated Rustylight extension bits from protocol/src/extensions.rs.
const extensions = [
  [1 << 0, "common.adaptive_bitrate", "adaptive_bitrate"],
  [1 << 1, "common.shared_clipboard", "clipboard"],
  [1 << 2, "common.latency_measurement", "latency_probe"],
  [1 << 3, "common.move_sessions_between_devices", "session_takeover"],
  [1 << 4, "common.display_selection_from_client", "display_select"],
  [1 << 5, "common.client_microphone", "microphone_output"],
  [1 << 6, "session.file_transfer", "clipboard"],
  [1 << 7, "common.restart_pc_from_client", "remote_restart"],
  [1 << 10, "common.sleep_pc_from_client", "remote_sleep"],
] as const;
export function Session({ state }: { state: HostState }) {
  const s = state.session;
  const points = useTimeline(s.active);
  if (!s.application) return null;
  const mbps = (v: number) => number.format(v / 1e6) + tr("session.mbps");
  const ms = (v: number | null) => v === null ? "—" : number.format(v) + tr("session.ms");
  const source = (value: string, field: string) => s.profile_overrides?.includes(field)
    ? `${value} · ${tr("session.from_device_profile")}`
    : value;
  const encoder = s.windows_encoder === "auto" ? tr("common.auto") : s.windows_encoder;
  const nv12Label = (value: string) => {
    const label = nv12Paths.find(([id]) => id === value)?.[1];
    return label ? tr(label) : value;
  };
  const usesNvenc = s.encoder === "NVENC" || !!s.nvenc_input;
  const rows: [MessageId, string][] = [
    ["session.device", state.profiles[s.client]?.name || s.client],
    ["session.application", s.application],
    ["common.display", diagnostic(s.screen)],
    ["session.moonlight_request", s.width + "×" + s.height + " · " + s.fps + " FPS"],
    ["common.encoder", s.windows_encoder === s.encoder ? source(s.encoder, "windows_encoder") : s.encoder],
    ["session.video", s.codec + " · " + mbps(s.bitrate)],
    ["session.requested_bitrate", mbps(s.requested_bitrate)],
    [
      "session.host_limit",
      s.bitrate_limit_mbps
        ? mbps(s.bitrate_limit_mbps * 1e6)
        : tr("session.unlimited"),
    ],
    ["session.configured_fec", s.fec_percent + "%"],
  ];
  if (s.startup) {
    // From the launch request to the first frame that left for the client, and where
    // the time went: a slow start is the screen being prepared far more often than the network.
    const seconds = (value: number) => number.format(value / 1000) + tr("session.s");
    const parts = [
      tr("session.screen_and_capture") + " " + seconds(s.startup.capture_ms),
      tr("session.first_frame") + " " + seconds(s.startup.first_frame_ms),
    ];
    if (s.startup.negotiation_ms != null)
      parts.unshift(tr("session.negotiation") + " " + seconds(s.startup.negotiation_ms));
    rows.push(["session.to_first_frame", seconds(s.startup.total_ms) + " · " + parts.join(" · ")]);
  }
  if (encoder && s.windows_encoder !== s.encoder) {
    rows.push(["session.configured_encoder", source(encoder, "windows_encoder")]);
  }
  if (usesNvenc && s.nvenc_preset != null) {
    rows.push(["common.performance_preset", source(`P${s.nvenc_preset}`, "nvenc")]);
  }
  if (s.nvenc_input) rows.push(["common.current_nvenc_input_format", s.nvenc_input]);
  if (s.nvenc_nv12_actual) {
    const actual = nv12Label(s.nvenc_nv12_actual);
    rows.push([nvencNv12Label, s.nvenc_nv12_actual === s.nvenc_nv12 ? source(actual, "nvenc_nv12") : actual]);
  }
  if (usesNvenc && s.nvenc_nv12 && s.nvenc_nv12 !== s.nvenc_nv12_actual) {
    rows.push(["session.configured_nv12_preparation", source(nv12Label(s.nvenc_nv12), "nvenc_nv12")]);
  }
  if (s.encoder === "AMF") {
    const driver = tr("common.driver_default");
    const quality = amfQualities.find(([id]) => id === s.amf?.quality)?.[1];
    const vbaq = s.amf?.vbaq;
    rows.push(
      [amfQualityLabel, source(quality ? tr(quality) : driver, "amf")],
      [
        amfVbaqLabel,
        source(vbaq == null ? driver : tr(vbaq ? "common.on" : "common.off"), "amf"),
      ],
    );
  }
  if (s.extensions != null) {
    const mask = s.extensions;
    const active = extensions.filter(([bit]) => (mask & bit) !== 0)
      .map(([, name, field]) => source(tr(name), field));
    rows.push(["common.extensions", active.join(", ") || tr("session.none_negotiated")]);
  }
  const latency: [MessageId, string][] = [];
  const network: [MessageId, string][] = [];
  const client: [MessageId, string][] = [];
  const audio: [MessageId, string][] = [];
  if (s.metrics) {
    rows.push(
      ["common.sending", number.format(s.metrics.send_fps) + tr("session.fps")],
      [
        "session.screen_updates",
        number.format(s.metrics.update_fps) + tr("session.fps"),
      ],
    );
    if (s.metrics.present_lag_p95_ms != null)
      latency.push([
        "session.composition_to_capture_p50_p95",
        ms(s.metrics.present_lag_p50_ms) + " / " + ms(s.metrics.present_lag_p95_ms),
      ]);
    latency.push(
      ["session.source_timestamp_to_udp_p95", ms(s.metrics.p95_ms)],
      ["session.source_timestamp_to_encoded_frame_p95", ms(s.metrics.source_to_ready_p95_ms)],
      ["session.encoded_frame_to_queue_p95", ms(s.metrics.ready_to_queue_p95_ms)],
      ["session.time_in_queue_p95", ms(s.metrics.queue_p95_ms)],
      ["session.dequeue_to_first_packet_p95", ms(s.metrics.dequeue_to_first_send_p95_ms)],
      ["session.first_to_last_packet_p95", ms(s.metrics.send_p95_ms)],
    );
    network.push(
      ["session.data_fec_packets", number.format(s.metrics.data_packets) + " / " + number.format(s.metrics.parity_packets)],
      ["session.actual_fec_parity_data", s.metrics.effective_fec_percent == null ? "—" : number.format(s.metrics.effective_fec_percent) + "%"],
      ["session.video_udp_bitrate_including_fec", mbps(s.metrics.video_udp_bps)],
      ["session.failed_frame_sends", number.format(s.metrics.send_errors)],
      ["session.skipped_before_encoding", number.format(s.production.skipped_before_encode)],
      ["session.idr_from_full_queue", number.format(s.production.backpressure_idr)],
      ["session.dropped_at_video_queue", number.format(s.production.queue_drops)],
      ["session.skipped_while_waiting_for_idr", number.format(s.production.waiting_for_idr + s.metrics.waiting_for_idr)],
    );
  }
  const reported = s.metrics?.client;
  if (reported) {
    client.push(
      ["session.packet_loss", number.format(lossPercent(reported)) + "%"],
      ["session.rtt_jitter", ms(reported.rtt_ms) + " / " + ms(reported.jitter_ms)],
      ["session.fec_repairs_per_second", number.format(reported.fec_recovered)],
      ["session.frames_lost_to_network_per_second", number.format(reported.network_drops)],
    );
    const dropped = discarded(reported);
    if (dropped !== null) client.push(["session.frames_discarded_before_display_per_second", number.format(dropped)]);
    const decoded = perSecond(reported.decoded, reported);
    if (decoded !== null) client.push(["session.decoded", number.format(decoded) + tr("session.fps")]);
    if (reported.decode_p95_ms !== null)
      client.push(["session.decode_time_p95", ms(reported.decode_p95_ms)]);
  }
  if (s.audio_device) audio.push(["session.audio_capture", s.audio_device]);
  if (s.audio_metrics)
    audio.push(
      [
        "session.discarded_audio",
        number.format(s.audio_metrics.discarded_frames / 48) + tr("session.ms"),
      ],
      ["session.of_which_at_capture", number.format(s.audio_metrics.capture_discarded_frames / 48) + tr("session.ms")],
      [
        "session.inserted_silence",
        number.format(s.audio_metrics.silence_frames / 48) + tr("session.ms"),
      ],
    );
  // A device profile of this host can make a stream set the screen's rate when the host
  // switches modes of physical displays or has the virtual display driver.
  const screen = {
    hz: screenRate(s.screen ?? ""),
    adjustable: state.capabilities.match_mode || state.capabilities.virtual_display === true,
  };
  const groups: [MessageId, [MessageId, string][]][] = [
    ["session.video_and_encoder", rows],
    ["session.host_latency", latency],
    ["session.network_and_error_correction", network],
    ["session.client", client],
    ["common.audio", audio],
  ];
  return (
    <section className="block session-detail" aria-labelledby="session-detail-title">
      <h2 id="session-detail-title" className="section-title">
        {tr(s.active ? "session.current_session" : "common.last_session")}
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
          <h3>{tr("session.last_10_minutes")}</h3>
          {!s.active && <h4 className="verdict-title">{tr("session.session_summary")}</h4>}
          {verdicts(points, s.fps, s.active, screen).map((verdict) => (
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
