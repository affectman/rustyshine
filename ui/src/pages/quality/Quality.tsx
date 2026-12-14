import { useEffect, useState } from "react";
import type { HostState, PageProps } from "../../entities/host/model";
import {
  linkSpeed,
  mainGpu,
  memory,
  type Hardware,
  type HardwareReport,
  type LinkKind,
} from "../../entities/host/hardware";
import { deviceName } from "../../entities/host/network";
import {
  hostText,
  presetCaption,
  presetFacts,
  presetMark,
  type HostText,
  type Preset,
} from "../../entities/host/tuning";
import { PresetCards, type PresetCard } from "../../features/presets/PresetCards";
import type { Mode } from "../../entities/mode/useMode";
import { go } from "../../shared/router";
import { tr, trHost, type MessageId } from "../../shared/i18n";
import { Icon, type IconName } from "../../shared/ui/Icon";
import { EncoderTest } from "./EncoderTest";
import "./quality.css";

export function Quality({
  state,
  post,
  mode,
  hardware,
}: PageProps & { mode: Mode; hardware: Hardware | null }) {
  return (
    <>
      <Passport state={state} hardware={hardware} mode={mode} />
      <EncoderTest state={state} post={post} hardware={hardware} mode={mode} />
      {state.tuning ? (
        <>
          <PresetStrip state={state} post={post} mode={mode} />
          {state.clients.length > 0 && <DevicePresets state={state} post={post} />}
        </>
      ) : (
        <p className="block hint">{tr("quality.presets_appear_after_rustyshine_service_is")}</p>
      )}
    </>
  );
}

const codecChips: [string, (codecs: string[], hdr: boolean, yuv444: boolean) => boolean][] = [
  ["H.264", (c) => c.includes("H.264")],
  ["HEVC", (c) => c.includes("HEVC")],
  ["AV1", (c) => c.includes("AV1")],
  ["HDR10", (c, hdr) => c.includes("HEVC Main10") || hdr],
  ["4:4:4", (c, _, yuv444) => c.includes("HEVC 4:4:4") || yuv444],
];

function Passport({ state, hardware, mode }: { state: HostState; hardware: Hardware | null; mode: Mode }) {
  const report = hardware?.report;
  const gpu = report ? mainGpu(report) : null;
  const codecs = gpu?.codecs.length ? gpu.codecs : state.capabilities.codecs;
  const hevc = gpu?.nvenc?.codecs.find((c) => c.codec === "HEVC");
  return (
    <section className="passport" aria-label={tr("quality.your_computer")}>
      <div className="passport-gpu">
        <h1 className="gpu-name">
          {gpu?.name || state.capabilities.encoders.join(" · ") || state.capabilities.os}
        </h1>
        <span className="gpu-meta">
          {[
            gpu?.encoder,
            gpu?.driver && tr("common.driver_value").replace("{value}", gpu.driver),
            gpu?.vram_mb ? tr("quality.value_video_memory").replace("{value}", memory(gpu.vram_mb)) : null,
            gpu?.nvenc?.engines && gpu.nvenc.engines > 1
              ? tr("quality.encoders_value").replace("{value}", String(gpu.nvenc.engines))
              : null,
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
        <div className="chips" aria-label={tr("quality.what_encoder_can_do")}>
          {codecChips.map(([name, has]) => {
            const on = has(codecs, !!hevc?.bit10, !!hevc?.yuv444);
            return (
              <span key={name} className={"chip " + (on ? "on" : "off")}>
                {on && <Icon name="check" size={14} />}
                {name}
                {!on && <span className="visually-hidden"> — {tr("common.no")}</span>}
              </span>
            );
          })}
        </div>
      </div>
      {report ? (
        <Spec report={report} state={state} mode={mode} />
      ) : (
        <p className="hint">{tr("common.reading_gpu_displays_and_network")}</p>
      )}
    </section>
  );
}

/** "DELL S2721DGF (\\.\DISPLAY1)" reads as "DELL S2721DGF"; a bare "\\.\DISPLAY1" as "DISPLAY1". */
export function monitorName(name: string) {
  return name.replace(/ \(\\\\\.\\DISPLAY\d+\)$/, "").replace(/^\\\\\.\\/, "");
}

const linkIcon: Record<LinkKind, IconName> = {
  ethernet: "ethernet",
  wifi: "wifi",
  vpn: "shield",
  virtual: "link",
  other: "link",
};
const linkName: Record<LinkKind, MessageId> = {
  ethernet: "quality.ethernet",
  wifi: "common.wi_fi",
  vpn: "quality.vpn",
  virtual: "quality.virtual_adapter",
  other: "common.network",
};

function Spec({ report, state, mode }: { report: HardwareReport; state: HostState; mode: Mode }) {
  const physical = report.displays.filter((d) => !d.virtual_display);
  const shown = mode === "manual" ? report.network : report.network.filter((a) => a.carries_bind || a.default_route);
  const link = report.network.find((a) => a.carries_bind);
  const s = report.system;
  const v = report.virtual_displays;
  return (
    <dl className="spec">
      <div className="spec-row">
        <dt>
          <Icon name="monitor" />
          {tr("quality.displays")}
        </dt>
        <dd>
          {physical.length === 0 && <span className="dim">{tr("quality.none_found_many")}</span>}
          {physical.map((d) => (
            <span key={d.id} className="spec-line">
              <strong>{monitorName(d.name)}</strong>
              {" · "}
              {d.width} × {d.height} · {d.hz} {tr("common.hz")}
              {d.max_hz > d.hz && (
                <span className="dim"> ({tr("common.up_to_value_hz").replace("{value}", String(d.max_hz))})</span>
              )}
              {d.hdr && " · HDR"}
            </span>
          ))}
        </dd>
      </div>
      <div className="spec-row">
        <dt>
          <Icon name={link ? linkIcon[link.kind] : "ethernet"} />
          {tr("common.network")}
        </dt>
        <dd>
          {shown.length === 0 && <span className="dim">{tr("quality.none_found_one")}</span>}
          {shown.map((a) => (
            <span key={a.name + a.addresses[0]} className="spec-line">
              <strong>{tr(linkName[a.kind])}</strong>
              {a.link_mbps ? " · " + linkSpeed(a.link_mbps) : ""}
              {" · "}
              {a.addresses.filter((x) => !x.includes(":"))[0] ?? a.addresses[0]}
              {mode === "manual" && <span className="dim"> · {a.name}</span>}
              {a.carries_bind && report.network.length > 1 && (
                <span className="dim"> · {tr("quality.carries_stream")}</span>
              )}
            </span>
          ))}
          {link?.kind === "wifi" && (
            <small className="hint">
              {tr("quality.cable_makes_streaming_steadier_wi_fi")}
            </small>
          )}
        </dd>
      </div>
      {s.cpu && (
        <div className="spec-row">
          <dt>
            <Icon name="cpu" />
            {tr("common.processor")}
          </dt>
          <dd>
            <span className="spec-line">
              <strong>{s.cpu}</strong>
              {s.cores ? (
                <span className="dim">
                  {" · "}
                  {tr("quality.cores_cores_threads_threads")
                    .replace("{cores}", String(s.cores))
                    .replace("{threads}", String(s.threads))}
                </span>
              ) : null}
            </span>
            {s.memory_mb > 0 && (
              <span className="spec-line">
                {tr("quality.memory")} · {memory(s.memory_mb)}
              </span>
            )}
          </dd>
        </div>
      )}
      <div className="spec-row">
        <dt>
          <Icon name="sliders" />
          {tr("quality.system")}
        </dt>
        <dd>
          <span className="spec-line">
            <strong>{s.os || state.capabilities.os}</strong>
            {mode === "manual" && s.build && <span className="dim"> · {s.build}</span>}
          </span>
          {state.capabilities.os === "Windows" && (
            <span className="spec-line">
              {tr("common.virtual_display")} ·{" "}
              {v.installed ? (
                ["Rustyshine Virtual Display", v.version, v.hdr ? "HDR10" : null].filter(Boolean).join(" ")
              ) : v.problem ? (
                <span className="dim">{tr("quality.driver_not_running_windows_code") + " " + v.problem}</span>
              ) : (
                <span className="dim">{tr("quality.driver_not_installed")}</span>
              )}
            </span>
          )}
          {state.capabilities.gamepad !== null && (
            <span className="spec-line">
              {tr("common.gamepads")} ·{" "}
              {state.capabilities.gamepad ? (
                "Rustyshine Virtual Gamepads"
              ) : (
                <span className="dim">{tr("quality.driver_not_installed")}</span>
              )}
            </span>
          )}
        </dd>
      </div>
    </dl>
  );
}

function PresetStrip({ state, post, mode }: PageProps & { mode: Mode }) {
  const tuning = state.tuning!;
  const current = tuning.host.current;
  const presets = tuning.presets.filter((p) => p.available || mode === "manual");
  const [selected, setSelected] = useState<string>(current?.id ?? (current === null ? "custom" : tuning.host.recommended));
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  // Follow the saved preset when it changes elsewhere (another tab, the manual mode).
  const savedKey = current ? `${current.id}:${current.exact}` : "custom";
  useEffect(() => {
    setSelected(current?.id ?? "custom");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [savedKey]);
  const apply = async (preset: Preset) => {
    setBusy(true);
    setError("");
    await post("/settings/preset", { id: preset.id, previous: tuning.host.fields }, (message) => setError(message));
    setBusy(false);
  };
  const cards: PresetCard[] = presets.map((preset) => {
    const isCurrent = current?.id === preset.id;
    const recommended = tuning.host.recommended === preset.id;
    return {
      id: preset.id,
      name: trHost(preset.name),
      ...presetMark(preset),
      caption: mode === "manual" ? presetFacts(preset).slice(0, 2).join(" · ") : tr(presetCaption[preset.id]),
      current: isCurrent ? (current?.exact ? "exact" : "modified") : undefined,
      recommended,
      unavailable: !preset.available,
      detail: (
        <>
          <PresetDetail preset={preset} mode={mode} reasons={recommended ? tuning.host.reasons : null} />
          {isCurrent && current?.exact ? (
            <p className="preset-active">
              <Icon name="check" />
              {tr("quality.in_use_for_every_device_without")}
            </p>
          ) : preset.available ? (
            <button type="button" className="primary large" disabled={busy} onClick={() => void apply(preset)}>
              {isCurrent ? tr("quality.restore_presets_values") : tr("quality.use_name").replace("{name}", trHost(preset.name))}
            </button>
          ) : (
            <p className="hint">{trHost(preset.unavailable_reason ?? "")}</p>
          )}
        </>
      ),
    };
  });
  if (current === null)
    cards.push({
      id: "custom",
      name: tr("common.custom"),
      mark: "—",
      unit: tr("common.manual"),
      caption: tr("common.custom_settings"),
      current: "exact",
      detail: (
        <>
          <p className="preset-summary">
            {tr("quality.settings_were_set_by_hand_and")}
          </p>
          <button type="button" className="large" onClick={() => go("#settings/encoding")}>
            <Icon name="sliders" />
            {tr("quality.open_encoding_settings")}
          </button>
        </>
      ),
    });
  return (
    <section className="block presets" aria-labelledby="presets-title">
      <h2 id="presets-title" className="headline">
        {tr("quality.how_to_stream")}
      </h2>
      <p className="intro">
        {tr("quality.preset_applies_to_every_device_without")}
      </p>
      <PresetCards label={tr("quality.how_to_stream")} cards={cards} selected={selected} onSelect={setSelected} />
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}

/** What a preset changes, in words; the exact values in the manual mode. */
export function PresetDetail({
  preset,
  mode,
  reasons,
}: {
  preset: Preset;
  mode: Mode;
  reasons: HostText[] | null;
}) {
  return (
    <>
      <p className="preset-summary">{trHost(preset.summary)}</p>
      {mode === "manual" && (
        <ul className="preset-facts" aria-label={tr("quality.what_preset_sets")}>
          {presetFacts(preset).map((f) => (
            <li key={f}>{f}</li>
          ))}
        </ul>
      )}
      {reasons && reasons.length > 0 && (
        <div className="preset-why">
          {reasons.map((r) => (
            <p key={r.text}>
              <Icon name="sparkle" size={16} />
              {hostText(r)}
            </p>
          ))}
        </div>
      )}
      {preset.measured && <p className="hint">{tr("quality.values_tuned_from_encoder_test")}</p>}
      {preset.notes.map((n) => (
        <p key={n.text} className="hint">
          {hostText(n)}
        </p>
      ))}
    </>
  );
}

function DevicePresets({ state, post }: PageProps) {
  const tuning = state.tuning!;
  const [error, setError] = useState("");
  return (
    <section className="block" aria-labelledby="device-presets-title">
      <div className="block-head">
        <h2 id="device-presets-title" className="section-title">
          {tr("quality.per_device")}
        </h2>
        <p className="hint">{tr("quality.for_example_wi_fi_for_laptop")}</p>
      </div>
      <ul className="device-presets">
        {state.clients.map((fp) => {
          const current = tuning.devices[fp]?.current ?? "inherit";
          const value: string = current === "inherit" ? "inherit" : (current?.id ?? "custom");
          return (
            <li key={fp}>
              <label className="device-preset">
                <span className="device-preset-name">{deviceName(state, fp)}</span>
                <select
                  value={value}
                  onChange={(event) => {
                    if (event.target.value === "custom") return;
                    setError("");
                    void post(
                      "/profile/preset",
                      { fingerprint: fp, id: event.target.value, previous: state.profiles[fp] ?? null },
                      (message) => setError(message),
                    );
                  }}
                >
                  <option value="inherit">
                    {tr("common.same_as_computer")}
                    {tuning.host.current
                      ? " · " + trHost(tuning.presets.find((p) => p.id === tuning.host.current?.id)?.name ?? "")
                      : ""}
                  </option>
                  {tuning.device_presets
                    .filter((p) => p.available)
                    .map((p) => (
                      <option key={p.id} value={p.id}>
                        {trHost(p.name)}
                        {current !== "inherit" && current?.id === p.id && !current.exact ? " · " + tr("common.modified") : ""}
                      </option>
                    ))}
                  {value === "custom" && <option value="custom">{tr("common.custom_settings")}</option>}
                </select>
              </label>
            </li>
          );
        })}
      </ul>
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
