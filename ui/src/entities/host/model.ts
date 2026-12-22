export type Option = { id: string; name: string };
/** A client's network reports within one second (seam::ClientSample). */
export type ClientSample = {
  reports: number;
  interval_ms: number;
  expected: number;
  lost: number;
  fec_recovered: number;
  network_drops: number;
  rtt_ms: number;
  jitter_ms: number;
  /** Null from clients that do not report their pipeline (Rustylight before 1.7). */
  queue_drops: number | null;
  /** Null when the client's application does not report its decoder. */
  decoded: number | null;
  decoder_drops: number | null;
  decode_p95_ms: number | null;
};
/** One second of a stream, from `/timeline` (seam::TimelinePoint). */
export type TimelinePoint = {
  t: number;
  send_fps: number;
  update_fps: number;
  video_mbps: number;
  p95_ms: number | null;
  present_lag_p95_ms: number | null;
  client: ClientSample | null;
};
export type InputPolicy = {
  keyboard: boolean;
  mouse: boolean;
  gamepad: boolean;
};
export type NvencInput = "nv12" | "bgra";
export type NvencNv12 = "video-processor" | "async-video-processor" | "shader";
export type NvencOptions = {
  preset: number | null;
  passes: string;
  spatial_aq: boolean | null;
  vbv_increase: number;
};
export type AmfQuality = "speed" | "balanced" | "quality";
/** AMD AMF choices. A missing or null field keeps the driver's own. */
export type AmfOptions = {
  quality?: AmfQuality | null;
  vbaq?: boolean | null;
};
export type Stream = InputPolicy & {
  bitrate_limit_mbps: number;
  fec_percent: number;
  linux_encoder: string;
  windows_encoder: string;
  nvenc: NvencOptions;
};
/** Which gamepad games see: the one closest to the device's controller, or a fixed one. */
export type VirtualGamepad = "auto" | "xbox" | "ds4" | "dualsense";
export type Profile = {
  name: string;
  display: string;
  audio_output: string | null;
  virtual_monitor: boolean;
  exclusive: boolean;
  match_mode: boolean;
  virtual_gamepad: VirtualGamepad;
  desktop_idle: boolean;
  /** Lock the computer when this device's stream ends. An older host does not send it. */
  lock_after_stream?: boolean;
  keyboard: boolean | null;
  mouse: boolean | null;
  gamepad: boolean | null;
  bitrate_limit_mbps: number | null;
  fec_percent: number | null;
  windows_encoder?: string | null;
  nvenc?: NvencOptions | null;
  nvenc_input?: NvencInput | null;
  nvenc_nv12?: NvencNv12 | null;
  amf?: AmfOptions | null;
  adaptive_bitrate?: boolean | null;
  clipboard?: boolean | null;
  microphone_output?: string | null;
};
export type Game = {
  name: string;
  executable: string;
  args: string[];
  working_directory: string | null;
  /** Runs with the owner's administrator rights. Windows only; absent means no. */
  elevated?: boolean;
  /** Command lines run before the game starts and after its session. Windows only; absent means none. */
  before?: string[];
  after?: string[];
};
export type Network = {
  bind: string;
  base: number;
  vpn: string | null;
  direct: boolean;
  upnp: boolean;
};
export type Extensions = {
  adaptive_bitrate: boolean;
  clipboard: boolean;
  latency_probe: boolean;
  session_takeover: boolean;
  display_select: boolean;
  remote_restart: boolean;
  remote_sleep: boolean;
  microphone_output: string;
};
export const defaultExtensions: Extensions = {
  adaptive_bitrate: true,
  clipboard: false,
  latency_probe: true,
  session_takeover: true,
  display_select: true,
  remote_restart: true,
  remote_sleep: true,
  microphone_output: "",
};
export type Experiments = {
  reference_invalidation: boolean;
  video_pacing: boolean;
  fused_cursor: boolean;
  gpu_priority: number | null;
  realtime_threads: boolean;
  segmented_send: boolean;
  present_phase: boolean;
  encode_on_arrival: boolean;
  traffic_priority: boolean;
  sign_in_monitor: boolean;
};
// Matches ExperimentSettings::default in src/host/settings.rs.
export const defaultExperiments: Experiments = {
  reference_invalidation: true,
  video_pacing: false,
  fused_cursor: true,
  gpu_priority: null,
  realtime_threads: false,
  segmented_send: true,
  present_phase: true,
  encode_on_arrival: false,
  traffic_priority: false,
  sign_in_monitor: true,
};
export type SessionAccess = "standard" | "administrator";
export type VirtualMicrophone = {
  /** The playback side, where the host plays the voice; empty without a cable. */
  output: string;
  /** The recording side as programs list it. */
  input: string;
  /** Windows plays its default sound into the cable. */
  default_output: boolean;
};
export type HostStatus =
  | { kind: "waiting" | "preparing" | "moving" | "reconnecting" }
  | { kind: "streaming"; width: number; height: number; fps: number; codec: string }
  | { kind: "audio_warning" | "restoring_displays" | "launch_failed" | "capture_interrupted"; detail: string };

export type TestState = "idle" | "running" | "done" | "failed" | "cancelled" | "unavailable";
export type HardwareTest = {
  state: TestState;
  available: boolean;
  unavailable_reason: string | null;
  progress: { done: number; total: number; label: string } | null;
  elapsed_ms: number;
  error: string | null;
};
export type HostState = {
  hardware?: { revision: string | null };
  onboarding?: { done: boolean };
  tuning?: import("./tuning").Tuning;
  hardware_test?: HardwareTest;
  /** A newer release, from the host's daily look; null without one. */
  update?: { version: string; page: string; download: string | null } | null;
  session_access?: SessionAccess;
  /** The installed host starts with Windows; absent where there is no such switch. */
  autostart?: boolean;
  pending: string | null;
  pending_label?: string | null;
  status: string;
  host_status?: HostStatus;
  screen: string;
  clients: string[];
  /** What paired devices call themselves; absent from hosts before 1.12. */
  client_names?: Record<string, string>;
  profiles: Record<string, Profile>;
  profile_errors?: Record<string, string>;
  token: string;
  app_ids: Record<string, number>;
  game_approvals?: boolean[];
  game_approval_error?: string | null;
  settings: {
    display: string;
    audio_output: string;
    games: Game[];
    stream: Stream;
    /** The owner turned off the daily look for a newer release. */
    no_update_check?: boolean;
    nvenc_input?: NvencInput;
    nvenc_nv12?: NvencNv12;
    amf?: AmfOptions;
    /** Experimental: offer AV1 of AMD's encoder. */
    amf_av1?: boolean;
    extensions?: Extensions;
    experiments?: Experiments;
  };
  capabilities: {
    os: string;
    games: boolean;
    match_mode: boolean;
    /** The host can lock the computer behind a device and stream the lock screen. */
    lock_after_stream?: boolean;
    gamepad: boolean | null;
    virtual_display: boolean | null;
    encoders: string[];
    nvenc_bgra?: boolean;
    codecs: string[];
    audio_outputs: Option[];
    default_audio: string;
    displays: Option[];
    diagnostics: string[];
    /** The cable for the client's microphone; absent where the host cannot install one. */
    virtual_microphone?: VirtualMicrophone | null;
  };
  /** The installation of the virtual microphone, started from this panel process. */
  microphone_setup?: { running: boolean; error: string | null; finished: number };
  session: {
    active: boolean;
    client: string;
    application: string;
    width: number;
    height: number;
    fps: number;
    codec: string;
    bitrate: number;
    requested_bitrate: number;
    /** How long the stream took to start, in milliseconds; absent until its first frame left. */
    startup?: {
      total_ms: number;
      negotiation_ms: number | null;
      capture_ms: number;
      first_frame_ms: number;
    } | null;
    bitrate_limit_mbps: number;
    fec_percent: number;
    encoder: string;
    windows_encoder?: string | null;
    nvenc_preset?: number | null;
    nvenc_input?: string | null;
    nvenc_nv12?: NvencNv12 | null;
    nvenc_nv12_actual?: NvencNv12 | null;
    /** The AMF choices the stream asked for; unset ones are the driver's. */
    amf?: AmfOptions | null;
    extensions?: number;
    profile_overrides?: string[];
    screen: string;
    audio_device?: string;
    metrics: {
      send_fps: number; video_udp_bps: number; update_fps: number; p95_ms: number | null;
      effective_fec_percent?: number | null;
      source_to_ready_p95_ms: number | null; ready_to_queue_p95_ms: number | null;
      queue_p95_ms: number | null; dequeue_to_first_send_p95_ms: number | null; send_p95_ms: number | null;
      /** Composition to capture of desktop updates; null when the capture does not report it. */
      present_lag_p50_ms: number | null; present_lag_p95_ms: number | null;
      /** What the client reported over the same second; only Rustylight sends reports. */
      client?: ClientSample | null;
      attempted: number; sent: number; send_errors: number; waiting_for_idr: number;
      data_packets: number; parity_packets: number; wire_bytes: number;
    } | null;
    production: { skipped_before_encode: number; backpressure_idr: number; queue_drops: number; waiting_for_idr: number };
    audio_metrics: { discarded_frames: number; capture_discarded_frames: number; silence_frames: number } | null;
  };
  network: {
    active: Network;
    saved: Network;
    pending: boolean;
    cli: { bind: string | null; base: number | null };
    interfaces: { address: string; name: string }[];
    tcp: number[];
    udp: number[];
    panel_port: number;
    warning: string | null;
  };
  admin?: {
    remote: boolean;
    address: string | null;
    fingerprint: string | null;
    error: string | null;
  };
};
export type Post = (path: string, data: unknown, reject?: (message: string, field?: string) => void) => Promise<boolean>;
export type PageProps = { state: HostState; post: Post };
export const inputLabels = {
  keyboard: "common.keyboard",
  mouse: "common.mouse",
  gamepad: "common.gamepad",
} as const;
export const inputKeys = ["keyboard", "mouse", "gamepad"] as const;
