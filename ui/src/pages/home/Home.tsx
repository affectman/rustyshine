import { useEffect, useRef, useState } from "react";
import type { PageProps } from "../../entities/host/model";
import type { Hardware } from "../../entities/host/hardware";
import { mainGpu } from "../../entities/host/hardware";
import { deviceName, moonlightAddresses, shortAddress } from "../../entities/host/network";
import { nv12Paths } from "../../entities/host/encoding";
import { statusText } from "../../entities/host/status";
import type { Mode } from "../../entities/mode/useMode";
import { diagnostic, language, tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";
import { confirmSheet } from "../../shared/ui/Sheet";
import { Session } from "../../widgets/session/Session";
import { Readiness } from "../../features/readiness/Readiness";
import { go } from "../../shared/router";
import { Devices } from "./Devices";
import { ConnectGuide } from "./ConnectGuide";
import "./home.css";

const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });

/** A PIN from the QR code on Rustylight's pairing screen (`#/pair?pin=1234`). */
function consumeLinkedPin() {
  const [route, query] = location.hash.split("?", 2);
  if (route !== "#/pair") return "";
  const params = new URLSearchParams(query);
  const pin = params.get("pin");
  if (pin === null) return "";
  params.delete("pin");
  const rest = params.size ? `?${params}` : "";
  history.replaceState(history.state, "", location.pathname + location.search + route + rest);
  return /^[0-9]{4}$/.test(pin) ? pin : "";
}

export function Home({
  state,
  post,
  mode,
  hardware,
}: PageProps & { mode: Mode; hardware: Hardware | null }) {
  const s = state.session;
  return (
    <>
      {state.pending ? (
        <Pairing
          key={state.pending}
          id={state.pending}
          label={state.pending_label ?? state.pending}
          post={post}
        />
      ) : s.active ? (
        <LiveScene state={state} post={post} />
      ) : (
        <ReadyScene state={state} post={post} hardware={hardware} />
      )}
      <Devices state={state} post={post} mode={mode} hardware={hardware} />
      {mode === "manual" && s.application && <Session state={state} />}
    </>
  );
}

function ReadyScene({ state, post, hardware }: PageProps & { hardware: Hardware | null }) {
  const [guide, setGuide] = useState(false);
  const addresses = moonlightAddresses(state, hardware);
  const base = state.network.active.base;
  // Bound to loopback, the host is unreachable from any device: say so instead
  // of presenting 127.0.0.1 as the address to type.
  const local = addresses.every((a) => a.startsWith("127.") || a.startsWith("[::1]"));
  const gpu = hardware ? mainGpu(hardware.report) : null;
  const status = state.host_status?.kind;
  const trouble =
    status === "restoring_displays" || status === "launch_failed" || status === "capture_interrupted";
  const last = state.session.application ? state.session : null;
  const title =
    status === "preparing"
      ? "home.preparing_display"
      : status === "reconnecting"
        ? "home.waiting_for_client"
        : status === "restoring_displays"
          ? "home.restoring_displays"
          : trouble
            ? "home.needs_attention"
            : state.clients.length
              ? "home.ready_to_connect"
              : "common.connect_device";
  return (
    <section className="scene ready" aria-labelledby="scene-title">
      <div className="scene-copy">
        <h1 id="scene-title" className="scene-title">
          {tr(title)}
        </h1>
        {trouble && <p className="notice">{statusText(state)}</p>}
        <Readiness hardware={hardware} />
        {state.update && (
          <p className="notice update" role="status">
            <Icon name="sparkle" size={18} />
            <span>
              {tr("home.rustyshine_version_is_out").replace("{version}", state.update.version)}{" "}
              {state.update.download && !state.admin?.remote ? (
                <>
                  <a href={state.update.download}>{tr("home.download_installer")}</a>
                  {" · "}
                </>
              ) : null}
              <a href={state.update.page} target="_blank" rel="noreferrer">
                {tr("home.whats_new")}
              </a>
              {state.update.download && !state.admin?.remote
                ? " " + tr("home.run_downloaded_file_rustyshine_service_installs")
                : ""}
            </span>
          </p>
        )}
        <p className="scene-lead">
          {local
            ? tr("home.right_now_host_is_reachable_from")
            : state.clients.length
              ? tr("home.open_rustylight_or_moonlight_on_your")
              : tr("home.add_this_computer_in_rustylight_or")}
        </p>
        <div className="scene-actions">
          {local && (
            <button className="primary large" onClick={() => go("#settings/network")}>
              <Icon name="ethernet" />
              {tr("home.set_up_network")}
            </button>
          )}
          <button className={(local ? "" : "primary ") + "large"} onClick={() => setGuide(true)}>
            <Icon name="plus" />
            {tr("home.connect_device_open_guide")}
          </button>
          {trouble && (
            <button
              className="large"
              onClick={async () => {
                if (
                  await confirmSheet({
                    title: tr("home.restore_displays"),
                    body: tr("home.rustyshine_will_bring_back_monitor_layout"),
                    action: tr("common.restore"),
                  })
                )
                  void post("/restore", {});
              }}
            >
              <Icon name="refresh" />
              {tr("common.restore_my_displays")}
            </button>
          )}
        </div>
        {last && (
          <p className="scene-last">
            {tr("common.last_session")} · {deviceName(state, last.client)} · {last.application}
            {last.width ? ` · ${last.width} × ${last.height}` : ""}
          </p>
        )}
      </div>
      <div className="plate" aria-label={tr("home.connection_address")}>
        {addresses.slice(0, 2).map((a) => {
          const text = shortAddress(a, base);
          return (
            <span
              key={a}
              className={"plate-address" + (local ? " local" : text.length > 16 ? " long" : "")}
            >
              {text}
            </span>
          );
        })}
        {local ? (
          <span className="plate-note warn">
            {tr("home.host_listens_on_this_computer_only")}
          </span>
        ) : (
          <span className="plate-note">
            {base === 47989
              ? tr("home.address_for_moonlight_and_rustylight")
              : tr("home.address_and_port_for_moonlight_and")}
          </span>
        )}
        <span className="plate-rule" />
        <span className="plate-host">
          <Icon name="gpu" size={22} />
          <span>
            <span className="plate-gpu">{gpu?.name ?? state.capabilities.os}</span>
            <span className="plate-codecs">
              {(gpu?.encoder
                ? [gpu.encoder, codecNames(gpu.codecs)]
                : [state.capabilities.encoders.join(" · "), codecNames(state.capabilities.codecs)]
              )
                .filter(Boolean)
                .join(" — ") || tr("home.no_hardware_encoder_found")}
            </span>
          </span>
        </span>
      </div>
      <ConnectGuide state={state} hardware={hardware} open={guide} onClose={() => setGuide(false)} />
    </section>
  );
}

function LiveScene({ state }: PageProps) {
  const s = state.session;
  const m = s.metrics;
  const name = deviceName(state, s.client);
  const nv12 = nv12Paths.find(([id]) => id === s.nvenc_nv12_actual)?.[1];
  const skipped =
    (s.production?.skipped_before_encode ?? 0) + (s.production?.queue_drops ?? 0) + (m?.send_errors ?? 0);
  const facts = [
    s.encoder,
    s.nvenc_preset != null ? `P${s.nvenc_preset}` : null,
    s.nvenc_input === "BGRA" || s.nvenc_input === "bgra" ? "BGRA" : nv12 ? tr(nv12) : null,
    s.fec_percent != null ? `FEC ${s.fec_percent}%` : null,
    s.bitrate_limit_mbps
      ? tr("home.ceiling_value_mbps").replace("{value}", String(s.bitrate_limit_mbps))
      : null,
  ].filter(Boolean) as string[];
  // Meters stay neutral and turn amber or red only past a threshold.
  const sendShare = m ? m.send_fps / Math.max(1, s.fps) : 0;
  // The pipeline spans a couple of frames; more than three is a visible lag.
  const latencyFrames = m?.p95_ms != null ? m.p95_ms / (1000 / Math.max(1, s.fps)) : 0;
  return (
    <section className="scene live" aria-labelledby="scene-title">
      <div className="scene-copy">
        <h1 id="scene-title" className="scene-title live-title">
          <span className="dot live" aria-hidden="true" />
          <span className="visually-hidden">{tr("home.streaming")}: </span>
          {name}
        </h1>
        <p className="scene-app">{s.application}</p>
        {s.width > 0 && (
          <p className="scene-mode">
            {s.width} × {s.height} · {s.fps} {tr("common.hz")} · {s.codec}
            {s.bitrate ? ` · ${number.format(s.bitrate / 1e6)} ${tr("home.mbps")}` : ""}
          </p>
        )}
        <div className="chips" aria-label={tr("home.what_host_uses")}>
          {facts.map((f) => (
            <span className="chip" key={f}>
              {f}
            </span>
          ))}
          {skipped > 0 && (
            <span className="chip warn-chip">
              {tr("home.frames_skipped_value").replace("{value}", number.format(skipped))}
            </span>
          )}
        </div>
        {s.screen && <p className="scene-last">{diagnostic(s.screen)}</p>}
      </div>
      <dl className="gauges">
        <div className="gauge">
          <dt>{tr("common.sending")}</dt>
          <dd>
            <span className="gauge-value">{m ? Math.round(m.send_fps) : "—"}</span>
            <span className="gauge-unit">/ {s.fps} {tr("home.fps")}</span>
          </dd>
          <Meter value={sendShare} level={sendShare < 0.75 ? "bad" : sendShare < 0.9 ? "warn" : undefined} />
        </div>
        <div className="gauge">
          <dt>{tr("home.capture_to_network_p95")}</dt>
          <dd>
            <span className="gauge-value">{m?.p95_ms != null ? number.format(m.p95_ms) : "—"}</span>
            <span className="gauge-unit">{tr("common.ms")}</span>
          </dd>
          <Meter
            value={latencyFrames / 3}
            level={latencyFrames > 3 ? "bad" : latencyFrames > 2 ? "warn" : undefined}
          />
        </div>
        <div className="gauge">
          <dt>{tr("home.video_with_fec")}</dt>
          <dd>
            <span className="gauge-value">{m ? number.format(m.video_udp_bps / 1e6) : "—"}</span>
            <span className="gauge-unit">{tr("home.mbps")}</span>
          </dd>
          <Meter value={m ? Math.min(1, m.video_udp_bps / Math.max(1, s.bitrate * 1.4)) : 0} />
        </div>
      </dl>
    </section>
  );
}

/** "H.264, HEVC, HDR10, 4:4:4" from the encoder's format list. */
function codecNames(codecs: string[]) {
  return codecs
    .map((c) => (c === "HEVC Main10" ? "HDR10" : c === "HEVC 4:4:4" ? "4:4:4" : c))
    .join(", ");
}

function Meter({ value, level }: { value: number; level?: "ok" | "warn" | "bad" }) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    ref.current?.style.setProperty("--fill", String(Math.max(0, Math.min(1, value))));
  }, [value]);
  return (
    <span className={"meter" + (level ? " " + level : "")} aria-hidden="true">
      <span ref={ref} className="meter-fill" />
    </span>
  );
}

export function Pairing({ id, label, post }: { id: string; label: string; post: PageProps["post"] }) {
  const [pin, setPin] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const readPin = () => {
      const linked = consumeLinkedPin();
      if (linked) setPin(linked);
    };
    readPin();
    addEventListener("hashchange", readPin);
    return () => removeEventListener("hashchange", readPin);
  }, []);
  useEffect(() => {
    input.current?.focus({ preventScroll: true });
  }, []);
  return (
    <section id="pair" className="scene pairing" aria-labelledby="pair-title">
      <div className="scene-copy">
        <h1 id="pair-title" className="scene-title">
          {tr("home.enter_digits_from_device")}
        </h1>
        <p className="scene-lead pairing-device">{label}</p>
        <form
          className="pin-form"
          onSubmit={async (event) => {
            event.preventDefault();
            if (busy) return;
            setBusy(true);
            setError("");
            await post("/pin", { id, pin }, (message) => setError(message));
            setBusy(false);
          }}
        >
          <label className="pin" htmlFor="pin">
            <span className="visually-hidden">{tr("home.four_digits_shown_on_client")}</span>
            <input
              ref={input}
              id="pin"
              name="pin"
              inputMode="numeric"
              autoComplete="one-time-code"
              maxLength={4}
              pattern="[0-9]{4}"
              required
              value={pin}
              onChange={(event) => setPin(event.target.value.replace(/\D/g, "").slice(0, 4))}
            />
            {[0, 1, 2, 3].map((i) => (
              <span
                key={i}
                className={"pin-cell" + (i === Math.min(pin.length, 3) ? " current" : "")}
                aria-hidden="true"
              >
                {pin[i] ?? ""}
              </span>
            ))}
          </label>
          {error && (
            <p className="form-error" role="alert">
              {error}
            </p>
          )}
          <div className="scene-actions">
            <button className="primary large" disabled={busy || pin.length !== 4}>
              <Icon name="check" />
              {tr("home.confirm_pin")}
            </button>
            <button type="button" className="large" onClick={() => void post("/pair/reject", { id })}>
              {tr("home.decline")}
            </button>
          </div>
        </form>
      </div>
      <aside className="pair-help">
        <h2 className="section-title">{tr("home.where_pin_comes_from")}</h2>
        <ol>
          <li>{tr("home.on_device_choose_this_computer_in")}</li>
          <li>{tr("home.client_shows_four_digits_enter_them")}</li>
          <li>{tr("home.once_confirmed_device_appears_in_list")}</li>
        </ol>
      </aside>
    </section>
  );
}

