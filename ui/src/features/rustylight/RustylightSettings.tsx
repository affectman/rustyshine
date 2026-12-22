import { useEffect, useRef } from "react";
import { defaultExtensions, type PageProps } from "../../entities/host/model";
import { diagnostic, tr, type MessageId } from "../../shared/i18n";
import { Check, Field, Options } from "../../shared/ui/forms";

export const rustylightNames = [
  "common.rustylight_features",
  "common.adaptive_bitrate",
  "common.shared_clipboard",
  "common.latency_measurement",
  "common.move_sessions_between_devices",
  "common.display_selection_from_client",
  "common.client_microphone",
] as const;

type Flag =
  | "adaptive_bitrate"
  | "clipboard"
  | "latency_probe"
  | "session_takeover"
  | "display_select"
  | "remote_restart"
  | "remote_sleep";

const flags: { key: Flag; label: MessageId; hint: MessageId }[] = [
  {
    key: "adaptive_bitrate",
    label: "common.adaptive_bitrate",
    hint: "rustylight.on_packet_loss_or_rising_latency",
  },
  {
    key: "clipboard",
    label: "common.shared_clipboard",
    hint: "rustylight.text_copied_on_host_or_client",
  },
  {
    key: "latency_probe",
    label: "common.latency_measurement",
    hint: "rustylight.client_measures_time_from_key_or",
  },
  {
    key: "session_takeover",
    label: "common.move_sessions_between_devices",
    hint: "rustylight.another_paired_device_can_continue_running",
  },
  {
    key: "display_select",
    label: "common.display_selection_from_client",
    hint: "rustylight.client_switches_capture_between_hosts_active",
  },
  {
    key: "remote_restart",
    label: "common.restart_pc_from_client",
    hint: "rustylight.paired_device_can_restart_this_pc",
  },
  {
    key: "remote_sleep",
    label: "common.sleep_pc_from_client",
    hint: "rustylight.paired_device_can_put_this_pc",
  },
];

/** Features only Rustylight clients use; Moonlight never sees them. */
export function RustylightSettings({ state, post }: PageProps) {
  const current = state.settings.extensions ?? defaultExtensions;
  const c = state.capabilities;
  return (
    <section id="rustylight">
      <h3>{tr("common.rustylight_features")}</h3>
      <p className="hint">
        {tr("rustylight.these_work_with_rustylight_client_and")}
      </p>
      {flags.map((flag) => (
        <div key={flag.key}>
          <Check
            label={flag.label}
            checked={current[flag.key]}
            onChange={(e) =>
              void post("/settings/extensions", { [flag.key]: e.target.checked })
            }
          />
          <small>{tr(flag.hint)}</small>
        </div>
      ))}
      <Field
        title="common.client_microphone"
        hint="rustylight.clients_voice_plays_on_selected_output"
      >
        <select
          id="microphoneOutput"
          value={current.microphone_output}
          onChange={(e) =>
            void post("/settings/extensions", {
              microphone_output: e.target.value,
            })
          }
        >
          <Options
            items={c.audio_outputs}
            selected={current.microphone_output}
            empty={tr("common.off_masculine")}
          />
        </select>
      </Field>
      <VirtualMicrophoneSetup state={state} post={post} />
    </section>
  );
}

/**
 * The virtual cable that turns the client's voice into a microphone for programs on
 * this PC. The host installs VB-CABLE on request and names both of its sides.
 */
function VirtualMicrophoneSetup({ state, post }: PageProps) {
  const cable = state.capabilities.virtual_microphone;
  const setup = state.microphone_setup;
  const selected = (state.settings.extensions ?? defaultExtensions).microphone_output;
  // The `finished` count when this page started an install, or null.
  const started = useRef<number | null>(null);
  useEffect(() => {
    // After the install this page started, send the voice into the new cable. The
    // inventory may list the cable a few seconds after the install ends.
    if (started.current === null || !setup || setup.running) return;
    if (setup.finished === started.current) return;
    if (setup.error) {
      started.current = null;
    } else if (cable?.output) {
      started.current = null;
      if (!selected) void post("/settings/extensions", { microphone_output: cable.output });
    }
  });
  if (!cable) return null;
  const installing = setup?.running ?? false;
  const use = () => void post("/settings/extensions", { microphone_output: cable.output });
  const install = () => {
    started.current = setup?.finished ?? 0;
    void post("/virtual-microphone/install", {}).then((ok) => {
      if (!ok) started.current = null;
    });
  };
  return (
    <div className="field">
      {!cable.output ? (
        <>
          <p className="hint">
            {tr(
              "rustylight.for_programs_on_this_pc_such",
            )}
          </p>
          {state.admin?.remote ? (
            <p className="hint">
              {tr("rustylight.you_can_install_cable_from_panel")}
            </p>
          ) : (
            <div className="actions">
              <button type="button" disabled={installing} onClick={install}>
                {tr(
                  installing
                    ? "rustylight.installing_approve_windows_prompt_on_this"
                    : "rustylight.install_virtual_microphone",
                )}
              </button>
            </div>
          )}
        </>
      ) : selected === cable.output ? (
        <p className="hint">
          {tr("rustylight.in_discord_and_other_programs_choose").replace(
            "{name}",
            cable.input,
          )}
        </p>
      ) : (
        <div className="actions">
          <button type="button" onClick={use}>
            {tr("rustylight.use_virtual_microphone")}
          </button>
        </div>
      )}
      {cable.default_output && (
        <p className="notice">
          {tr(
            "rustylight.windows_plays_its_default_sound_into",
          )}
        </p>
      )}
      {setup?.error && !installing && (
        <p className="form-error" role="alert">
          {diagnostic(setup.error)}
        </p>
      )}
    </div>
  );
}
