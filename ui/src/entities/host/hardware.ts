import { useEffect, useRef, useState } from "react";
import { tr } from "../../shared/i18n";
import { accessHeaders } from "./useHost";

/** Mirrors src/platform/hardware.rs. */
export type GpuInfo = {
  name: string;
  vendor: string;
  vendor_id: number;
  device_id: number;
  vram_mb: number;
  driver: string | null;
  encoder: string | null;
  preferred: boolean;
  codecs: string[];
  nvenc: {
    engines: number | null;
    codecs: {
      codec: string;
      max_width: number;
      max_height: number;
      bit10: boolean;
      yuv444: boolean;
      async_encode: boolean;
      ref_invalidation: boolean;
    }[];
  } | null;
};
export type MonitorInfo = {
  id: string;
  name: string;
  gpu: string | null;
  primary: boolean;
  width: number;
  height: number;
  hz: number;
  native_width: number;
  native_height: number;
  max_hz: number;
  hdr: boolean;
  virtual_display: boolean;
};
export type LinkKind = "ethernet" | "wifi" | "vpn" | "virtual" | "other";
export type NetworkAdapter = {
  name: string;
  description: string;
  kind: LinkKind;
  up: boolean;
  link_mbps: number | null;
  addresses: string[];
  default_route: boolean;
  carries_bind: boolean;
};
export type HardwareReport = {
  system: {
    os: string;
    build: string;
    cpu: string;
    cores: number;
    threads: number;
    memory_mb: number;
  };
  gpus: GpuInfo[];
  displays: MonitorInfo[];
  /** Rustyshine Virtual Display: running, HDR10, driver version and Windows problem code. */
  virtual_displays: { installed: boolean; hdr: boolean; version: string; problem: number };
  network: NetworkAdapter[];
  /** What the system's firewall does with connections to the host. Absent or null
      where the host cannot tell: macOS, Linux, an older capture worker. */
  firewall?: {
    inbound: "open" | "allowed" | "blocked" | "no_rule";
    public_network: boolean;
  } | null;
  diagnostics: string[];
};
/** One measured step of the encoder test, ready to show. Mirrors `TestRow` in
    src/platform/encoder_test.rs. */
export type TestRow = {
  group: "modes" | "presets" | "paths" | "options";
  label: string;
  detail: string;
  p95_us: number;
  budget_us: number;
  verdict: "fits" | "tight" | "over" | "failed";
  error?: string;
};
export type TestResult = {
  state: "none" | "valid" | "stale";
  stale_reason: string | null;
  completed_at_ms: number | null;
  /** Steps the test ran; a step can fill two rows. */
  steps: number;
  rows: TestRow[];
};
export type Hardware = {
  revision: string;
  generated_at_ms: number;
  report: HardwareReport;
  test?: TestResult;
};

/** The passport is fetched on demand and again only when /state reports a new
    revision; an older host without the route leaves it null. */
export function useHardware(revision: string | null | undefined, enabled: boolean) {
  const [hardware, setHardware] = useState<Hardware | null>(null);
  const [failed, setFailed] = useState(false);
  const loaded = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (!enabled) return;
    if (loaded.current !== undefined && loaded.current === revision) return;
    loaded.current = revision;
    const controller = new AbortController();
    fetch("/hardware", {
      headers: accessHeaders(),
      cache: "no-store",
      redirect: "error",
      signal: controller.signal,
    })
      .then((response) => (response.ok ? response.json() : null))
      .then((reply: Hardware | null) => {
        if (reply?.report) {
          setHardware(reply);
          setFailed(false);
        } else setFailed(true);
      })
      .catch(() => {
        if (!controller.signal.aborted) setFailed(true);
      });
    return () => controller.abort();
  }, [revision, enabled]);
  return { hardware, failed };
}

/** The primary GPU: the preferred encoder adapter, else the first with an encoder. */
export function mainGpu(report: HardwareReport) {
  return (
    report.gpus.find((g) => g.preferred) ??
    report.gpus.find((g) => g.encoder) ??
    report.gpus[0] ??
    null
  );
}

export function memory(mb: number) {
  return mb >= 1024
    ? tr("host.value_gb").replace("{value}", String(Math.round(mb / 1024)))
    : tr("host.value_mb").replace("{value}", String(mb));
}

export function linkSpeed(mbps: number | null) {
  if (!mbps) return null;
  return mbps >= 1000 && mbps % 100 === 0
    ? tr("host.value_gbps").replace("{value}", String(mbps / 1000).replace(".", ","))
    : tr("host.value_mbps").replace("{value}", String(mbps));
}
