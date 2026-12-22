import { useRef, useState } from "react";
import { diagnostic, tr } from "../../shared/i18n";
import { Check, Field, Options, SaveForm, str } from "../../shared/ui/forms";
import { confirmSheet } from "../../shared/ui/Sheet";
import { useDraft } from "../../shared/ui/useDraft";
import {
  inputKeys,
  inputLabels,
  type PageProps,
  type Profile,
  type VirtualGamepad,
} from "../../entities/host/model";
import { deviceName } from "../../entities/host/network";
import {
  EncodingOverrides,
  ExtensionOverrides,
  encodingDefaults,
  extensionDefaults,
  overrideDraft,
} from "./ProfileOverrides";

function profileDraft(profile: Partial<Profile>) {
  return {
    ...overrideDraft(profile),
    audio_output: profile.audio_output ?? null,
    keyboard: profile.keyboard ?? null,
    mouse: profile.mouse ?? null,
    gamepad: profile.gamepad ?? null,
    bitrate_limit_mbps: String(profile.bitrate_limit_mbps ?? ""),
    fec_percent: String(profile.fec_percent ?? ""),
  };
}

export function DeviceProfile({ state, post, id }: { id: string } & PageProps) {
  const draft = useDraft(state.profiles[id] ?? null);
  return (
    <details className="device">
      <ProfileFields key={draft.key} state={state} post={post} id={id} draft={draft} />
    </details>
  );
}

/** Every device parameter, for the manual mode's device sheet. */
export function DeviceProfileForm({ state, post, id }: { id: string } & PageProps) {
  const draft = useDraft(state.profiles[id] ?? null);
  return (
    <div className="device device-form">
      <ProfileFields key={draft.key} state={state} post={post} id={id} draft={draft} bare />
    </div>
  );
}

function ProfileFields({ state, post, id, draft, bare }: PageProps & { id: string; bare?: boolean; draft: ReturnType<typeof useDraft<Profile | null>> }) {
  const p: Partial<Profile> = draft.base ?? {};
  const caps = state.capabilities;
  const [virtual, setVirtual] = useState(p.virtual_monitor ?? false);
  const [overrides, setOverrides] = useState(() => profileDraft(p));
  const [source, setSource] = useState("");
  const [failure, setFailure] = useState<{ field: string; message: string }>();
  const encoding = useRef<HTMLDetailsElement>(null);
  const extensions = useRef<HTMLDetailsElement>(null);
  // A host that streams the lock screen may lock behind a device. A profile that already
  // asks for it keeps the checkbox, so that it can be turned off anywhere.
  const lockable = !!(caps.lock_after_stream || p.lock_after_stream);
  const peers = state.clients.filter((peer) => peer !== id && !state.profile_errors?.[peer]);
  const canCopy = peers.includes(source);
  const fieldError = (field: string) => failure?.field === field ? failure.message : undefined;
  function edit(changes: Partial<typeof overrides>) {
    setOverrides((current) => ({ ...current, ...changes }));
  }
  const name = deviceName(state, id);
  const description = virtual
    ? p.exclusive
      ? "common.virtual_display_only"
      : "common.virtual_display"
    : p.match_mode
      ? "common.physical_display_in_moonlight_mode"
      : "common.physical_display";
  async function save(data: FormData, reject: (message: string) => void) {
    const optional = (value: string) => value === "" ? null : Number(value);
    const nvenc = overrides.nvenc;
    const saved = await post("/profile", {
      fingerprint: id,
      previous: draft.base,
      profile: {
        ...p,
        ...overrides,
        name: str(data, "name").trim(),
        virtual_monitor: virtual,
        exclusive: data.has("exclusive"),
        match_mode: data.has("match"),
        virtual_gamepad: (str(data, "virtual_gamepad") || p.virtual_gamepad) as VirtualGamepad,
        desktop_idle: caps.os === "Windows" ? data.has("desktop_idle") : p.desktop_idle,
        lock_after_stream: lockable ? data.has("lock_after_stream") : false,
        display: str(data, "display"),
        nvenc: nvenc && { ...nvenc, vbv_increase: Number(nvenc.vbv_increase) },
        bitrate_limit_mbps: optional(overrides.bitrate_limit_mbps),
        fec_percent: optional(overrides.fec_percent),
      },
    }, (message, field) => {
      const group = field?.split(".")[0];
      const visibleEncoderField = group && Object.hasOwn(encodingDefaults, group)
        && (group === "windows_encoder" || caps.encoders.includes(group === "amf" ? "AMF" : "NVENC"));
      const section = visibleEncoderField ? encoding.current
        : group && Object.hasOwn(extensionDefaults, group) ? extensions.current : null;
      if (field && section) {
        section.open = true;
        setFailure({ field, message });
      } else {
        reject(message);
      }
    });
    if (saved) draft.reload();
    return saved;
  }
  return (
    <>
      {!bare && (
        <summary>
          {name}
          <small>{tr(description)}</small>
        </summary>
      )}
      {!bare && state.profile_errors?.[id] && (
        <p role="alert">{tr("common.correct_profile_so_this_device_can")} {diagnostic(state.profile_errors[id])}</p>
      )}
      <SaveForm
        submit={save}
        edit={() => {
          setFailure(undefined);
          draft.edit();
        }}
        reload={draft.stale ? draft.reload : undefined}
        label="device_profile.save_profile"
      >
        {(change) => (
          <>
            <Field title="common.device_name">
              <input
                name="name"
                maxLength={64}
                defaultValue={p.name}
                placeholder={name}
              />
            </Field>
            {(caps.virtual_display !== null || p.virtual_monitor) && (
              <Check
                label="device_profile.use_virtual_display"
                checked={virtual}
                disabled={!caps.virtual_display && !p.virtual_monitor}
                onChange={(e) => setVirtual(e.target.checked)}
              />
            )}
            {caps.virtual_display === false && (
              <small>
                {tr("device_profile.virtual_display_needs_rustyshine_virtual_display")}
              </small>
            )}
            <div hidden={virtual}>
              <Field title="device_profile.physical_display_for_this_device">
                <select name="display" defaultValue={p.display}>
                  <Options
                    items={caps.displays}
                    selected={p.display ?? ""}
                    empty={tr("device_profile.use_host_setting")}
                  />
                </select>
              </Field>
            </div>
            <div hidden={!virtual}>
              <Check
                name="exclusive"
                label="device_profile.turn_off_physical_displays"
                defaultChecked={p.exclusive}
              />
            </div>
            <div hidden={virtual || !caps.match_mode}>
              <Check
                name="match"
                label="device_profile.match_moonlight_resolution_and_refresh_rate"
                defaultChecked={p.match_mode}
              />
            </div>
            {caps.os === "Windows" && (
              <Check
                name="desktop_idle"
                label="device_profile.save_bandwidth_and_gpu_power_when"
                defaultChecked={p.desktop_idle}
              />
            )}
            {lockable && (
              <>
                <Check
                  name="lock_after_stream"
                  label="device_profile.lock_windows_when_this_device_disconnects"
                  defaultChecked={p.lock_after_stream}
                />
                <small>{tr("device_profile.pc_shows_lock_screen_when_stream_ends")}</small>
              </>
            )}
            {(caps.gamepad !== null || (p.virtual_gamepad ?? "auto") !== "auto") && (
              <Field title="device_profile.gamepad_that_games_see" hint="device_profile.auto_picks_closest_gamepad">
                <select name="virtual_gamepad" defaultValue={p.virtual_gamepad}>
                  <option value="auto">{tr("common.auto")}</option>
                  <option value="xbox">Xbox Series</option>
                  <option value="ds4">DualShock 4</option>
                  <option value="dualsense">DualSense</option>
                </select>
              </Field>
            )}
            <details>
              <summary>{tr("device_profile.device_audio_input_and_network")}</summary>
              {(caps.audio_outputs.length > 0 || overrides.audio_output != null) && (
                <Field title="common.audio_source">
                  <select
                    value={overrides.audio_output ?? "inherit"}
                    onChange={(event) => edit({ audio_output: event.target.value === "inherit" ? null : event.target.value })}
                  >
                    <option value="inherit">{tr("device_profile.use_host_setting")}</option>
                    <Options
                      items={caps.audio_outputs}
                      selected={overrides.audio_output ?? ""}
                      empty={tr("common.system_default")}
                    />
                  </select>
                </Field>
              )}
              {inputKeys
                .filter((k) => k !== "gamepad" || caps.gamepad)
                .map((k) => (
                  <Field title={inputLabels[k]} key={k}>
                    <select
                      value={String(overrides[k] ?? "")}
                      onChange={(event) => edit({ [k]: event.target.value === "" ? null : event.target.value === "true" })}
                    >
                      <option value="">{tr("device_profile.use_host_setting")}</option>
                      <option value="true">{tr("device_profile.allow")}</option>
                      <option value="false">{tr("device_profile.block")}</option>
                    </select>
                  </Field>
                ))}
              <Field title="common.video_bitrate_limit_mbps" hint="device_profile.0_removes_limit">
                <input
                  type="number"
                  min={0}
                  max={250}
                  value={overrides.bitrate_limit_mbps}
                  onChange={(event) => edit({ bitrate_limit_mbps: event.target.value })}
                  placeholder={tr("device_profile.use_host_setting")}
                />
              </Field>
              <Field title="common.video_redundancy_fec">
                <input
                  type="number"
                  min={0}
                  max={100}
                  value={overrides.fec_percent}
                  onChange={(event) => edit({ fec_percent: event.target.value })}
                  placeholder={tr("device_profile.use_host_setting")}
                />
              </Field>
            </details>
            {caps.os === "Windows" && (
              <>
                <EncodingOverrides
                  state={state}
                  overrides={overrides}
                  edit={edit}
                  reset={() => { edit(encodingDefaults); change(); }}
                  error={fieldError}
                  detailsRef={encoding}
                />
                <ExtensionOverrides
                  state={state}
                  overrides={overrides}
                  edit={edit}
                  reset={() => { edit(extensionDefaults); change(); }}
                  error={fieldError}
                  detailsRef={extensions}
                />
              </>
            )}
            {peers.length > 0 && (
              <>
                <Field title="device_profile.copy_settings_from">
                  <select value={canCopy ? source : ""} onChange={(event) => {
                    setSource(event.target.value);
                    event.stopPropagation();
                  }}>
                    <option value="">{tr("device_profile.choose_device")}</option>
                    {peers.map((peer) => (
                      <option value={peer} key={peer}>
                        {deviceName(state, peer)}
                      </option>
                    ))}
                  </select>
                </Field>
                <button className="action" type="button" disabled={!canCopy} onClick={() => {
                  setOverrides(profileDraft(state.profiles[source] ?? {}));
                  change();
                }}>
                  {tr("device_profile.copy")}
                </button>
              </>
            )}
          </>
        )}
      </SaveForm>
      <button
        className="action destructive"
        onClick={async () => {
          if (
            await confirmSheet({
              title: tr("common.revoke_access_for_name").replace("{name}", () => name),
              body: tr("common.next_connection_will_need_pin"),
              action: tr("common.revoke_access"),
              danger: true,
            })
          )
            void post("/unpair", { fingerprint: id });
        }}
      >
        {tr("common.revoke_access")}
      </button>
    </>
  );
}
